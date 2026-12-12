//! Clean-room Apple GrandSlam SRP-6a, 2FA (trusted device + SMS), and `com.apple.gs.xcode.auth` client.

use std::time::Duration;

use aes::Aes256;
use aes::cipher::{BlockModeDecrypt, KeyIvInit, block_padding::Pkcs7};
use aes_gcm::{AeadInOut, AesGcm, KeyInit, Nonce};
use base64::Engine;
use hmac::{Hmac, KeyInit as HmacKeyInit, Mac};
use plist::{Dictionary, Value};
use ql_types::{ErrorCode, QlError, SecretString};
use rand::Rng;
use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderValue};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use srp::ClientVerifier;
use srp::groups::G2048;
use tracing::{debug, info, warn};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::errors::{map_apple_error, map_apple_http_error};
use crate::profile::{ProtocolProfile, apple_http_builder, read_response_text, validate_apple_url};

const URL_BAG_ENDPOINT: &str = "https://gsa.apple.com/grandslam/GsService2/lookup";
const GSA_AUTH_URL: &str = "https://gsa.apple.com/auth";
const GSA_VERIFY_PHONE_URL: &str = "https://gsa.apple.com/auth/verify/phone";
const GSA_VERIFY_PHONE_CODE_URL: &str = "https://gsa.apple.com/auth/verify/phone/securitycode";

fn service_retry_delay(attempt: usize, jitter_ms: u64) -> Duration {
    Duration::from_millis(250 * (1 << attempt.min(2)) + jitter_ms.min(100))
}

/// Trusted phone number registered on an Apple Account for SMS/voice 2FA.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustedPhoneNumber {
    pub id: u64,
    pub display: String,
    pub push_mode: String,
}

/// Authenticated Apple session tokens.
#[derive(Clone, Serialize, Deserialize, ZeroizeOnDrop)]
pub struct AuthenticatedSession {
    pub apple_id: String,
    pub adsid: String,
    pub gs_idms_token: String,
    pub xcode_token: String,
    pub client_info: String,
    pub user_agent: String,
}

/// Pending 2FA challenge held in daemon memory until the user submits a code.
#[derive(Clone)]
pub struct PendingTwoFactor {
    pub apple_id: String,
    pub password: SecretString,
    pub adsid: String,
    pub gs_idms_token: String,
    pub client_info: String,
    pub user_agent: String,
    pub url_bag: Dictionary,
    pub anisette_binding: Option<(String, String)>,
    pub method: TwoFactorMethod,
    pub trusted_phones: Vec<TrustedPhoneNumber>,
    pub selected_phone_id: Option<u64>,
    pub selected_phone_mode: String,
    pub scnt: Option<String>,
    pub apple_session_id: Option<String>,
}

impl std::fmt::Debug for AuthenticatedSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AuthenticatedSession(<redacted>)")
    }
}

impl std::fmt::Debug for PendingTwoFactor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PendingTwoFactor(<redacted>)")
    }
}

impl Drop for PendingTwoFactor {
    fn drop(&mut self) {
        self.adsid.zeroize();
        self.gs_idms_token.zeroize();
        self.scnt.zeroize();
        self.apple_session_id.zeroize();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TwoFactorMethod {
    TrustedDevice,
    Sms,
}

#[derive(Debug, Clone)]
pub enum LoginOutcome {
    Authenticated(AuthenticatedSession),
    NeedsTwoFactor(Box<PendingTwoFactor>),
}

/// Low-level GrandSlam HTTP client enforcing `validate_apple_url`, `Content-Type: text/xml`,
/// `http1_title_case_headers`, and `Connection: close`.
#[derive(Clone)]
pub struct GrandSlamClient {
    http: reqwest::Client,
    profile: ProtocolProfile,
    pub client_info: String,
    pub user_agent: String,
    pub url_bag: Dictionary,
}

impl GrandSlamClient {
    pub async fn connect(client_info: String, user_agent: String) -> Result<Self, QlError> {
        let profile = ProtocolProfile::compiled_default()?;
        let http = apple_http_builder()
            .retry(reqwest::retry::never())
            .build()
            .map_err(|e| {
                QlError::new(
                    ErrorCode::AppleGrandSlamUnavailable,
                    format!("failed to create Apple HTTP client: {e}"),
                    true,
                )
            })?;

        let _ = validate_apple_url(URL_BAG_ENDPOINT)?;
        let resp = http
            .get(URL_BAG_ENDPOINT)
            .header("X-Mme-Client-Info", &client_info)
            .header("User-Agent", &user_agent)
            .header("Connection", "close")
            .send()
            .await
            .map_err(|e| {
                QlError::new(
                    ErrorCode::AppleGrandSlamUnavailable,
                    format!("URL bag lookup failed: {e}"),
                    true,
                )
            })?;

        let status = resp.status();
        let body = read_response_text(resp, ErrorCode::AppleGrandSlamUnavailable).await?;
        if !status.is_success() {
            let is_html = body.to_ascii_lowercase().contains("<html");
            return Err(map_apple_http_error(status.as_u16(), is_html));
        }

        let dict: Dictionary = plist::from_bytes(body.as_bytes()).map_err(|e| {
            QlError::new(
                ErrorCode::AppleGrandSlamUnavailable,
                format!("failed parsing URL bag plist: {e}"),
                false,
            )
        })?;
        let url_bag = dict
            .get("urls")
            .and_then(Value::as_dictionary)
            .cloned()
            .ok_or_else(|| {
                QlError::new(
                    ErrorCode::AppleGrandSlamUnavailable,
                    "URL bag missing 'urls' dictionary",
                    false,
                )
            })?;

        Ok(Self {
            http,
            profile,
            client_info,
            user_agent,
            url_bag,
        })
    }

    pub fn url(&self, key: &str) -> Result<String, QlError> {
        self.url_bag
            .get(key)
            .and_then(Value::as_string)
            .map(str::to_owned)
            .ok_or_else(|| {
                QlError::new(
                    ErrorCode::AppleGrandSlamUnavailable,
                    format!("URL bag missing key '{key}'"),
                    false,
                )
            })
    }

    fn plist_headers(&self, extra_headers: Option<HeaderMap>) -> HeaderMap {
        let mut headers = HeaderMap::new();
        let mime = crate::claim_for(crate::RequestClass::GsaLoginSrp, crate::AnisetteOrigin::Mac)
            .content_type;
        headers.insert(CONTENT_TYPE, HeaderValue::from_static(mime));
        headers.insert("Accept", HeaderValue::from_static(mime));
        if let Ok(v) = HeaderValue::from_str(&self.client_info) {
            headers.insert("X-Mme-Client-Info", v);
        }
        if let Ok(v) = HeaderValue::from_str(&self.user_agent) {
            headers.insert("User-Agent", v);
        }
        if let Ok(v) = HeaderValue::from_str(&self.profile.xcode_version) {
            headers.insert("X-Xcode-Version", v);
        }
        headers.insert(
            "X-Apple-App-Info",
            HeaderValue::from_static("com.apple.gs.xcode.auth"),
        );
        headers.insert("Connection", HeaderValue::from_static("close"));
        if let Some(extra) = extra_headers {
            for (k, v) in extra {
                if let Some(name) = k {
                    headers.insert(name, v);
                }
            }
        }

        headers
    }

    pub async fn post_plist(
        &self,
        url: &str,
        body: &Dictionary,
        extra_headers: Option<HeaderMap>,
    ) -> Result<Dictionary, QlError> {
        let _ = validate_apple_url(url)?;
        let mut xml_buf = Vec::new();
        plist::to_writer_xml(&mut xml_buf, body).map_err(|e| {
            QlError::new(
                ErrorCode::Internal,
                format!("plist encode error: {e}"),
                false,
            )
        })?;

        let headers = self.plist_headers(extra_headers);

        let max_attempts = usize::from(self.profile.max_503_retries.min(3)) + 1;
        for attempt in 0..max_attempts {
            let resp = self
                .http
                .post(url)
                .headers(headers.clone())
                .body(xml_buf.clone())
                .send()
                .await
                .map_err(|e| {
                    QlError::new(
                        ErrorCode::AppleGrandSlamUnavailable,
                        format!("Apple request failed: {e}"),
                        true,
                    )
                })?;

            let status = resp.status();
            let text = read_response_text(resp, ErrorCode::AppleGrandSlamUnavailable).await?;

            if status.as_u16() == 503 && attempt + 1 < max_attempts {
                let jitter_ms = rand::thread_rng().gen_range(0..=100);
                warn!("Apple returned HTTP 503; retrying after a backoff");
                tokio::time::sleep(service_retry_delay(attempt, jitter_ms)).await;
                continue;
            }
            if !status.is_success() {
                let is_html = text.to_ascii_lowercase().contains("<html");
                return Err(map_apple_http_error(status.as_u16(), is_html));
            }

            let dict: Dictionary = plist::from_bytes(text.as_bytes()).map_err(|e| {
                QlError::new(
                    ErrorCode::AppleGrandSlamUnavailable,
                    format!("invalid Apple plist response: {e}"),
                    false,
                )
            })?;
            return dict
                .get("Response")
                .and_then(Value::as_dictionary)
                .cloned()
                .ok_or_else(|| {
                    QlError::new(
                        ErrorCode::AppleGrandSlamUnavailable,
                        "Apple response missing 'Response' dictionary",
                        false,
                    )
                });
        }

        Err(map_apple_http_error(503, false))
    }

    /// Executes GrandSlam SRP-6a `init` + `complete` and returns either an authenticated session
    /// (with `com.apple.gs.xcode.auth` token) or a `NeedsTwoFactor` challenge.
    pub async fn login_srp(
        &self,
        apple_id: &str,
        password: &SecretString,
        cpd: &Dictionary,
        anisette_http_headers: &HeaderMap,
        delivery: Option<TwoFactorMethod>,
    ) -> Result<LoginOutcome, QlError> {
        let gs_url = self.url("gsService")?;
        let srp_client = srp::Client::<G2048, Sha256>::new_with_options(false);
        let mut a: Vec<u8> = (0..32).map(|_| rand::random::<u8>()).collect();
        let a_pub = srp_client.compute_public_ephemeral(&a);

        // Step 1: init
        let mut req1_inner = Dictionary::new();
        req1_inner.insert("A2k".to_owned(), Value::Data(a_pub));
        req1_inner.insert("cpd".to_owned(), Value::Dictionary(cpd.clone()));
        req1_inner.insert("o".to_owned(), Value::String("init".to_owned()));
        req1_inner.insert(
            "ps".to_owned(),
            Value::Array(vec![
                Value::String("s2k".to_owned()),
                Value::String("s2k_fo".to_owned()),
            ]),
        );
        req1_inner.insert("u".to_owned(), Value::String(apple_id.to_owned()));

        let mut hdr = Dictionary::new();
        hdr.insert("Version".to_owned(), Value::String("1.0.1".to_owned()));
        let mut req1 = Dictionary::new();
        req1.insert("Header".to_owned(), Value::Dictionary(hdr.clone()));
        req1.insert("Request".to_owned(), Value::Dictionary(req1_inner));

        let resp1 = self.post_plist(&gs_url, &req1, None).await?;
        check_gsa_status(&resp1)?;

        let salt = get_data(&resp1, "s")?;
        let b_pub = get_data(&resp1, "B")?;
        let iters = resp1
            .get("i")
            .and_then(Value::as_signed_integer)
            .ok_or_else(|| {
                QlError::new(
                    ErrorCode::AppleGrandSlamUnavailable,
                    "missing SRP iterations",
                    false,
                )
            })?;
        let cookie = get_str(&resp1, "c")?;
        let sp = get_str(&resp1, "sp")?;

        let iters = bounded_srp_iterations(iters)?;
        let mut hashed_pw = Zeroizing::new(Sha256::digest(password.expose().as_bytes()).to_vec());
        let pw_input = Zeroizing::new(if sp == "s2k_fo" {
            hex::encode(&*hashed_pw).into_bytes()
        } else {
            std::mem::take(&mut *hashed_pw)
        });
        let worker_salt = salt.to_vec();
        let pbkdf2_key = tokio::task::spawn_blocking(move || {
            let mut key = Zeroizing::new([0u8; 32]);
            pbkdf2::pbkdf2::<Hmac<Sha256>>(&pw_input, &worker_salt, iters, key.as_mut()).map_err(
                |e| QlError::new(ErrorCode::Internal, format!("PBKDF2 failed: {e}"), false),
            )?;
            Ok::<_, QlError>(key)
        })
        .await
        .map_err(|e| {
            QlError::new(
                ErrorCode::Internal,
                format!("PBKDF2 worker failed: {e}"),
                false,
            )
        })??;

        let verifier = srp_client
            .process_reply(&a, apple_id.as_bytes(), pbkdf2_key.as_ref(), salt, b_pub)
            .map_err(|e| {
                QlError::new(
                    ErrorCode::AppleInvalidCredentials,
                    format!("SRP proof computation failed: {e}"),
                    false,
                )
            })?;
        a.zeroize();
        drop(pbkdf2_key);

        // Step 2: complete
        let mut req2_inner = Dictionary::new();
        req2_inner.insert("M1".to_owned(), Value::Data(verifier.proof().to_vec()));
        req2_inner.insert("c".to_owned(), Value::String(cookie.to_owned()));
        req2_inner.insert("cpd".to_owned(), Value::Dictionary(cpd.clone()));
        req2_inner.insert("o".to_owned(), Value::String("complete".to_owned()));
        req2_inner.insert("u".to_owned(), Value::String(apple_id.to_owned()));
        let mut req2 = Dictionary::new();
        req2.insert("Header".to_owned(), Value::Dictionary(hdr));
        req2.insert("Request".to_owned(), Value::Dictionary(req2_inner));

        let resp2 = self.post_plist(&gs_url, &req2, None).await?;
        check_gsa_status(&resp2)?;

        let m2 = get_data(&resp2, "M2")?;
        verifier.verify_server(m2).map_err(|e| {
            QlError::new(
                ErrorCode::AppleInvalidCredentials,
                format!("Apple server proof M2 mismatch: {e}"),
                false,
            )
        })?;

        let spd_enc = get_data(&resp2, "spd")?;
        let spd_dec = Zeroizing::new(decrypt_spd_cbc(&verifier, spd_enc)?);
        let spd: Dictionary = plist::from_bytes(&spd_dec).map_err(|e| {
            QlError::new(
                ErrorCode::AppleGrandSlamUnavailable,
                format!("failed parsing decrypted SPD plist: {e}"),
                false,
            )
        })?;

        let adsid = get_str(&spd, "adsid")?.to_owned();
        let gs_idms_token = get_str(&spd, "GsIdmsToken")?.to_owned();

        let status_dict = resp2.get("Status").and_then(Value::as_dictionary);
        let au = status_dict
            .and_then(|s| s.get("au"))
            .and_then(Value::as_string);
        let hsc = status_dict
            .and_then(|s| s.get("hsc"))
            .and_then(Value::as_signed_integer);

        let sms_required = au == Some("secondaryAuth");
        if sms_required || au == Some("trustedDeviceSecondaryAuth") || hsc == Some(409) {
            let mut pending = PendingTwoFactor {
                apple_id: apple_id.to_owned(),
                password: password.clone(),
                adsid,
                gs_idms_token,
                client_info: self.client_info.clone(),
                user_agent: self.user_agent.clone(),
                url_bag: self.url_bag.clone(),
                anisette_binding: None,
                method: if sms_required {
                    TwoFactorMethod::Sms
                } else {
                    delivery.unwrap_or(TwoFactorMethod::TrustedDevice)
                },
                trusted_phones: Vec::new(),
                selected_phone_id: None,
                selected_phone_mode: "sms".to_owned(),
                scnt: None,
                apple_session_id: None,
            };
            if delivery.is_some() && pending.method == TwoFactorMethod::Sms {
                info!("Apple ID requires 2FA; opening phone challenge");
                self.request_sms_2fa_code(&mut pending, None, anisette_http_headers)
                    .await?;
            } else if delivery == Some(TwoFactorMethod::TrustedDevice) {
                if hsc != Some(409) {
                    let push_url = self.url("trustedDeviceSecondaryAuth")?;
                    self.send_2fa_get(
                        &push_url,
                        &pending.adsid,
                        &pending.gs_idms_token,
                        anisette_http_headers,
                        None,
                    )
                    .await?;
                }
                info!("Apple ID requires trusted-device 2FA verification");
            }
            return Ok(LoginOutcome::NeedsTwoFactor(Box::new(pending)));
        }

        let xcode_token = self.fetch_xcode_app_token(&spd, cpd).await?;
        Ok(LoginOutcome::Authenticated(AuthenticatedSession {
            apple_id: apple_id.to_owned(),
            adsid,
            gs_idms_token,
            xcode_token,
            client_info: self.client_info.clone(),
            user_agent: self.user_agent.clone(),
        }))
    }

    /// Validates a 6-digit trusted-device 2FA code via `validateCode`.
    pub async fn validate_trusted_2fa_code(
        &self,
        pending: &PendingTwoFactor,
        code: &str,
        anisette_http_headers: &HeaderMap,
    ) -> Result<(), QlError> {
        let validate_url = self.url("validateCode")?;
        self.send_2fa_get(
            &validate_url,
            &pending.adsid,
            &pending.gs_idms_token,
            anisette_http_headers,
            Some(code),
        )
        .await
    }

    fn build_gsa_json_headers(
        &self,
        adsid: &str,
        gs_idms_token: &str,
        scnt: Option<&str>,
        apple_session_id: Option<&str>,
        anisette_http_headers: &HeaderMap,
        include_content_type: bool,
    ) -> HeaderMap {
        let identity =
            base64::engine::general_purpose::STANDARD.encode(format!("{adsid}:{gs_idms_token}"));
        let mut headers = anisette_http_headers.clone();
        if let Ok(v) = HeaderValue::from_str(&identity) {
            headers.insert("X-Apple-Identity-Token", v);
        }
        if let Ok(v) = HeaderValue::from_str(&self.client_info) {
            headers.insert("X-Mme-Client-Info", v);
        }
        if let Ok(v) = HeaderValue::from_str(&self.user_agent) {
            headers.insert("User-Agent", v);
        }
        headers.insert(
            "X-Apple-App-Info",
            HeaderValue::from_static("com.apple.gs.xcode.auth"),
        );
        headers.insert(
            "Accept",
            HeaderValue::from_static(
                crate::claim_for(
                    crate::RequestClass::GsaTwoFactorSms,
                    crate::AnisetteOrigin::Mac,
                )
                .content_type,
            ),
        );
        headers.insert("Accept-Language", HeaderValue::from_static("en-us"));
        if include_content_type {
            headers.insert(
                CONTENT_TYPE,
                HeaderValue::from_static(
                    crate::claim_for(
                        crate::RequestClass::GsaTwoFactorSms,
                        crate::AnisetteOrigin::Mac,
                    )
                    .content_type,
                ),
            );
        }
        headers.insert("Connection", HeaderValue::from_static("close"));
        if let Some(s) = scnt
            && let Ok(v) = HeaderValue::from_str(s)
        {
            headers.insert("scnt", v);
        }
        if let Some(sid) = apple_session_id
            && let Ok(v) = HeaderValue::from_str(sid)
        {
            headers.insert("X-Apple-ID-Session-Id", v);
        }
        headers
    }

    /// Opens the phone challenge. Apple can send a code during this request (HTTP 201).
    async fn open_phone_challenge(
        &self,
        endpoint: &str,
        pending: &mut PendingTwoFactor,
        anisette_http_headers: &HeaderMap,
    ) -> Result<bool, QlError> {
        let headers = self.build_gsa_json_headers(
            &pending.adsid,
            &pending.gs_idms_token,
            pending.scnt.as_deref(),
            pending.apple_session_id.as_deref(),
            anisette_http_headers,
            false,
        );
        let resp = self
            .http
            .get(endpoint)
            .headers(headers)
            .send()
            .await
            .map_err(|e| {
                QlError::new(
                    ErrorCode::AppleSmsUnavailable,
                    format!("failed fetching trusted phone numbers: {e}"),
                    false,
                )
            })?;
        let status = resp.status();
        capture_session_headers(resp.headers(), pending);
        let body = read_response_text(resp, ErrorCode::AppleSmsUnavailable).await?;
        if !status.is_success() {
            return Err(QlError::new(
                ErrorCode::AppleSmsUnavailable,
                extract_apple_service_error(&body)
                    .unwrap_or_else(|| format!("Could not load trusted phones (HTTP {status})")),
                false,
            ));
        }
        let parsed = serde_json::from_str::<serde_json::Value>(&body).map_err(|_| {
            QlError::new(
                ErrorCode::AppleSmsUnavailable,
                "Invalid trusted phone response",
                false,
            )
        })?;
        pending.trusted_phones = parse_trusted_phones(&parsed);
        if status == reqwest::StatusCode::CREATED {
            let (phone_id, mode) = parsed
                .get("trustedPhoneNumber")
                .and_then(parse_phone_entry)
                .map(|phone| (phone.id, phone.push_mode))
                .map_or_else(|| resolve_phone_choice(&pending.trusted_phones, None), Ok)?;
            pending.method = TwoFactorMethod::Sms;
            pending.selected_phone_id = Some(phone_id);
            pending.selected_phone_mode = mode;
            return Ok(true);
        }
        Ok(false)
    }

    /// Starts or resends SMS/voice 2FA code delivery.
    pub async fn request_sms_2fa_code(
        &self,
        pending: &mut PendingTwoFactor,
        requested_phone_id: Option<u64>,
        anisette_http_headers: &HeaderMap,
    ) -> Result<(), QlError> {
        let _ = validate_apple_url(GSA_VERIFY_PHONE_URL)?;
        let _ = validate_apple_url(GSA_AUTH_URL)?;
        self.request_sms_2fa_code_at(
            GSA_AUTH_URL,
            GSA_VERIFY_PHONE_URL,
            pending,
            requested_phone_id,
            anisette_http_headers,
        )
        .await
    }

    async fn request_sms_2fa_code_at(
        &self,
        auth_endpoint: &str,
        endpoint: &str,
        pending: &mut PendingTwoFactor,
        requested_phone_id: Option<u64>,
        anisette_http_headers: &HeaderMap,
    ) -> Result<(), QlError> {
        if pending.trusted_phones.is_empty()
            && self
                .open_phone_challenge(auth_endpoint, pending, anisette_http_headers)
                .await?
        {
            return Ok(());
        }

        let (used_id, mut used_mode) = resolve_phone_choice(
            &pending.trusted_phones,
            requested_phone_id.or(pending.selected_phone_id),
        )?;

        let headers = self.build_gsa_json_headers(
            &pending.adsid,
            &pending.gs_idms_token,
            pending.scnt.as_deref(),
            pending.apple_session_id.as_deref(),
            anisette_http_headers,
            true,
        );
        let payload = serde_json::json!({
            "phoneNumber": { "id": used_id },
            "mode": used_mode,
        });

        let resp = self
            .http
            .put(endpoint)
            .headers(headers)
            .json(&payload)
            .send()
            .await
            .map_err(|e| {
                QlError::new(
                    ErrorCode::AppleSmsUnavailable,
                    format!("SMS 2FA request failed: {e}"),
                    false,
                )
            })?;
        capture_session_headers(resp.headers(), pending);
        let status = resp.status();
        let body = read_response_text(resp, ErrorCode::AppleSmsUnavailable)
            .await
            .map_err(|error| QlError {
                retryable: false,
                ..error
            })?;
        if let Ok(response) = serde_json::from_str::<serde_json::Value>(&body) {
            let phones = parse_trusted_phones(&response);
            if !phones.is_empty() {
                pending.trusted_phones = phones;
            }
            if let Some(mode) = response
                .get("mode")
                .and_then(serde_json::Value::as_str)
                .filter(|mode| !mode.is_empty())
            {
                used_mode = mode.to_owned();
            }
        }

        // A delivery request may already have triggered an SMS even if its response failed.
        if !status.is_success() {
            let detail = extract_apple_service_error(&body).unwrap_or_else(|| {
                format!("Apple rejected SMS 2FA request (HTTP {})", status.as_u16())
            });
            return Err(QlError::new(ErrorCode::AppleSmsUnavailable, detail, false));
        }

        pending.method = TwoFactorMethod::Sms;
        pending.selected_phone_id = Some(used_id);
        pending.selected_phone_mode = used_mode;
        debug!("SMS 2FA verification code requested from Apple");
        Ok(())
    }

    /// Validates a 6-digit SMS/voice 2FA code via `POST https://gsa.apple.com/auth/verify/phone/securitycode`.
    pub async fn validate_sms_2fa_code(
        &self,
        pending: &PendingTwoFactor,
        code: &str,
        anisette_http_headers: &HeaderMap,
    ) -> Result<(), QlError> {
        let _ = validate_apple_url(GSA_VERIFY_PHONE_CODE_URL)?;
        let phone_id = pending.selected_phone_id.ok_or_else(|| {
            QlError::new(
                ErrorCode::AppleSmsUnavailable,
                "Request a new SMS code before verifying it",
                false,
            )
        })?;
        let mode = if pending.selected_phone_mode.is_empty() {
            "sms"
        } else {
            pending.selected_phone_mode.as_str()
        };
        let headers = self.build_gsa_json_headers(
            &pending.adsid,
            &pending.gs_idms_token,
            pending.scnt.as_deref(),
            pending.apple_session_id.as_deref(),
            anisette_http_headers,
            true,
        );
        let payload = serde_json::json!({
            "phoneNumber": { "id": phone_id },
            "mode": mode,
            "securityCode": { "code": code },
        });
        let resp = self
            .http
            .post(GSA_VERIFY_PHONE_CODE_URL)
            .headers(headers)
            .json(&payload)
            .send()
            .await
            .map_err(|e| {
                QlError::new(
                    ErrorCode::AppleTwoFactorFailed,
                    format!("SMS 2FA validation request failed: {e}"),
                    false,
                )
            })?;
        let status = resp.status();
        let body = read_response_text(resp, ErrorCode::AppleGrandSlamUnavailable).await?;
        if !status.is_success() {
            let detail = extract_apple_service_error(&body).unwrap_or_else(|| {
                format!("SMS 2FA verification rejected (HTTP {})", status.as_u16())
            });
            return Err(QlError::new(ErrorCode::AppleTwoFactorFailed, detail, false));
        }
        debug!("SMS 2FA verification code accepted by Apple");
        Ok(())
    }

    async fn send_2fa_get(
        &self,
        url: &str,
        adsid: &str,
        gs_idms_token: &str,
        anisette_http_headers: &HeaderMap,
        security_code: Option<&str>,
    ) -> Result<(), QlError> {
        let _ = validate_apple_url(url)?;
        let identity =
            base64::engine::general_purpose::STANDARD.encode(format!("{adsid}:{gs_idms_token}"));
        let mut headers = anisette_http_headers.clone();
        if let Ok(v) = HeaderValue::from_str(&identity) {
            headers.insert("X-Apple-Identity-Token", v);
        }
        if let Ok(v) = HeaderValue::from_str(&self.client_info) {
            headers.insert("X-Mme-Client-Info", v);
        }
        if let Ok(v) = HeaderValue::from_str(&self.user_agent) {
            headers.insert("User-Agent", v);
        }
        if let Some(c) = security_code
            && let Ok(v) = HeaderValue::from_str(c)
        {
            headers.insert("security-code", v);
        }
        headers.insert("Connection", HeaderValue::from_static("close"));

        let resp = self
            .http
            .get(url)
            .headers(headers)
            .send()
            .await
            .map_err(|e| {
                QlError::new(
                    ErrorCode::AppleTwoFactorFailed,
                    format!("2FA request failed: {e}"),
                    false,
                )
            })?;
        let status = resp.status();
        if !status.is_success() {
            let body = read_response_text(resp, ErrorCode::AppleTwoFactorFailed).await?;
            return Err(QlError::new(
                ErrorCode::AppleTwoFactorFailed,
                extract_apple_service_error(&body)
                    .unwrap_or_else(|| format!("Apple rejected the 2FA request (HTTP {status})")),
                false,
            ));
        }
        debug!("2FA request accepted by Apple");
        Ok(())
    }

    async fn fetch_xcode_app_token(
        &self,
        spd: &Dictionary,
        cpd: &Dictionary,
    ) -> Result<String, QlError> {
        let app_name = "com.apple.gs.xcode.auth";
        let dsid = get_str(spd, "adsid")?;
        let auth_token = get_str(spd, "GsIdmsToken")?;
        let session_key = get_data(spd, "sk")?;
        let c = spd.get("c").cloned().ok_or_else(|| {
            QlError::new(
                ErrorCode::AppleGrandSlamUnavailable,
                "Apple plist missing key 'c'",
                false,
            )
        })?;

        let mut mac = <Hmac<Sha256> as HmacKeyInit>::new_from_slice(session_key).map_err(|e| {
            QlError::new(ErrorCode::Internal, format!("HMAC init error: {e}"), false)
        })?;
        mac.update(b"apptokens");
        mac.update(dsid.as_bytes());
        mac.update(app_name.as_bytes());
        let checksum = mac.finalize().into_bytes().to_vec();

        let mut req_inner = Dictionary::new();
        req_inner.insert(
            "app".to_owned(),
            Value::Array(vec![Value::String(app_name.to_owned())]),
        );
        req_inner.insert("c".to_owned(), c);
        req_inner.insert("checksum".to_owned(), Value::Data(checksum));
        req_inner.insert("cpd".to_owned(), Value::Dictionary(cpd.clone()));
        req_inner.insert("o".to_owned(), Value::String("apptokens".to_owned()));
        req_inner.insert("u".to_owned(), Value::String(dsid.to_owned()));
        req_inner.insert("t".to_owned(), Value::String(auth_token.to_owned()));

        let mut hdr = Dictionary::new();
        hdr.insert("Version".to_owned(), Value::String("1.0.1".to_owned()));
        let mut req = Dictionary::new();
        req.insert("Header".to_owned(), Value::Dictionary(hdr));
        req.insert("Request".to_owned(), Value::Dictionary(req_inner));

        let gs_url = self.url("gsService")?;
        let resp = self.post_plist(&gs_url, &req, None).await?;
        check_gsa_status(&resp)?;

        let et = get_data(&resp, "et")?;
        let decrypted = Zeroizing::new(decrypt_apptoken_gcm(et, session_key)?);
        let token_plist: Dictionary = plist::from_bytes(&decrypted).map_err(|e| {
            QlError::new(
                ErrorCode::AppleGrandSlamUnavailable,
                format!("failed parsing decrypted app token plist: {e}"),
                false,
            )
        })?;
        let token = token_plist
            .get("t")
            .and_then(Value::as_dictionary)
            .and_then(|t| t.get(app_name))
            .and_then(Value::as_dictionary)
            .and_then(|a| a.get("token"))
            .and_then(Value::as_string)
            .ok_or_else(|| {
                QlError::new(
                    ErrorCode::AppleGrandSlamUnavailable,
                    "decrypted app token missing com.apple.gs.xcode.auth token",
                    false,
                )
            })?;
        Ok(token.to_owned())
    }
}

fn bounded_srp_iterations(iterations: i64) -> Result<u32, QlError> {
    u32::try_from(iterations)
        .ok()
        .filter(|value| (1..=500_000).contains(value))
        .ok_or_else(|| {
            QlError::new(
                ErrorCode::AppleGrandSlamUnavailable,
                "Apple SRP iteration count is outside the supported range",
                false,
            )
        })
}

fn check_gsa_status(resp: &Dictionary) -> Result<(), QlError> {
    if let Some(status) = resp.get("Status").and_then(Value::as_dictionary)
        && let Some(ec) = status.get("ec").and_then(Value::as_signed_integer)
        && ec != 0
    {
        let em = status
            .get("em")
            .and_then(Value::as_string)
            .unwrap_or("Apple authentication error");
        return Err(map_apple_error(ec, em));
    }
    Ok(())
}

fn get_str<'a>(d: &'a Dictionary, key: &str) -> Result<&'a str, QlError> {
    d.get(key).and_then(Value::as_string).ok_or_else(|| {
        QlError::new(
            ErrorCode::AppleGrandSlamUnavailable,
            format!("Apple plist missing string key '{key}'"),
            false,
        )
    })
}

fn get_data<'a>(d: &'a Dictionary, key: &str) -> Result<&'a [u8], QlError> {
    d.get(key).and_then(Value::as_data).ok_or_else(|| {
        QlError::new(
            ErrorCode::AppleGrandSlamUnavailable,
            format!("Apple plist missing data key '{key}'"),
            false,
        )
    })
}

fn hmac_session_key(verifier: &ClientVerifier<Sha256>, label: &[u8]) -> Result<Vec<u8>, QlError> {
    let mut mac = <Hmac<Sha256> as HmacKeyInit>::new_from_slice(verifier.key())
        .map_err(|e| QlError::new(ErrorCode::Internal, format!("HMAC error: {e}"), false))?;
    mac.update(label);
    Ok(mac.finalize().into_bytes().to_vec())
}

fn decrypt_spd_cbc(verifier: &ClientVerifier<Sha256>, data: &[u8]) -> Result<Vec<u8>, QlError> {
    let mut key = hmac_session_key(verifier, b"extra data key:")?;
    let mut iv_full = hmac_session_key(verifier, b"extra data iv:")?;
    let dec = cbc::Decryptor::<Aes256>::new_from_slices(&key, &iv_full[..16]).map_err(|e| {
        QlError::new(
            ErrorCode::Internal,
            format!("AES-CBC init failed: {e}"),
            false,
        )
    })?;
    let out = dec.decrypt_padded_vec::<Pkcs7>(data).map_err(|e| {
        QlError::new(
            ErrorCode::AppleGrandSlamUnavailable,
            format!("SPD AES-CBC decrypt failed: {e}"),
            false,
        )
    })?;
    key.zeroize();
    iv_full.zeroize();
    Ok(out)
}

fn decrypt_apptoken_gcm(data: &[u8], session_key: &[u8]) -> Result<Vec<u8>, QlError> {
    if data.len() < 3 + 16 + 16 {
        return Err(QlError::new(
            ErrorCode::AppleGrandSlamUnavailable,
            "invalid encrypted app token format",
            false,
        ));
    }
    type Aes256Gcm16 = AesGcm<Aes256, aes::cipher::typenum::U16>;
    let key = aes_gcm::Key::<Aes256Gcm16>::try_from(session_key)
        .map_err(|_| QlError::new(ErrorCode::Internal, "invalid 32-byte session key", false))?;
    let cipher = Aes256Gcm16::new(&key);
    let nonce = Nonce::<aes::cipher::typenum::U16>::try_from(&data[3..19])
        .map_err(|_| QlError::new(ErrorCode::Internal, "invalid 16-byte GCM nonce", false))?;
    let mut buf = data[19..].to_vec();
    cipher
        .decrypt_in_place(&nonce, &data[0..3], &mut buf)
        .map_err(|_| {
            QlError::new(
                ErrorCode::AppleGrandSlamUnavailable,
                "failed decrypting Apple app token (AES-GCM)",
                false,
            )
        })?;
    Ok(buf)
}

fn capture_session_headers(headers: &HeaderMap, pending: &mut PendingTwoFactor) {
    if let Some(scnt) = headers.get("scnt").and_then(|v| v.to_str().ok())
        && !scnt.is_empty()
    {
        pending.scnt = Some(scnt.to_owned());
    }
    if let Some(sid) = headers
        .get("x-apple-id-session-id")
        .and_then(|v| v.to_str().ok())
        && !sid.is_empty()
    {
        pending.apple_session_id = Some(sid.to_owned());
    }
}

fn resolve_phone_choice(
    phones: &[TrustedPhoneNumber],
    requested_phone_id: Option<u64>,
) -> Result<(u64, String), QlError> {
    phones
        .iter()
        .find(|item| requested_phone_id.is_none_or(|id| item.id == id))
        .map(|item| (item.id, item.push_mode.clone()))
        .ok_or_else(|| {
            QlError::new(
                ErrorCode::AppleSmsUnavailable,
                "Apple did not confirm the requested trusted phone number",
                false,
            )
        })
}

fn parse_phone_entry(obj: &serde_json::Value) -> Option<TrustedPhoneNumber> {
    let id = obj.get("id").and_then(serde_json::Value::as_u64)?;
    let display = obj
        .get("numberWithDialCode")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            obj.get("obfuscatedNumber")
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
        .or_else(|| {
            obj.get("lastTwoDigits")
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.is_empty())
                .map(|d| format!("•••• {d}"))
        })
        .unwrap_or_else(|| format!("Phone #{id}"));
    let push_mode = obj
        .get("pushMode")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("sms")
        .to_owned();
    Some(TrustedPhoneNumber {
        id,
        display,
        push_mode,
    })
}

fn parse_trusted_phones(val: &serde_json::Value) -> Vec<TrustedPhoneNumber> {
    if let Some(arr) = val
        .get("trustedPhoneNumbers")
        .and_then(serde_json::Value::as_array)
    {
        let parsed: Vec<TrustedPhoneNumber> = arr.iter().filter_map(parse_phone_entry).collect();
        if !parsed.is_empty() {
            return parsed;
        }
    }
    if let Some(single) = val.get("trustedPhoneNumber")
        && let Some(entry) = parse_phone_entry(single)
    {
        return vec![entry];
    }
    Vec::new()
}

fn extract_apple_service_error(body: &str) -> Option<String> {
    let val: serde_json::Value = serde_json::from_str(body).ok()?;
    let first = val
        .get("serviceErrors")
        .and_then(serde_json::Value::as_array)
        .and_then(|arr| arr.first())?;
    let message = first
        .get("message")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty())?;
    let code = first.get("code").and_then(|c| {
        c.as_str()
            .map(str::to_owned)
            .or_else(|| c.as_i64().map(|n| n.to_string()))
    });
    match code {
        Some(c) if !c.is_empty() => Some(format!("{message} (code {c})")),
        _ => Some(message.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::unwrap_used)]
    fn compiled_profile_matches_real_plist_and_sms_headers() {
        let client = GrandSlamClient {
            http: apple_http_builder().build().unwrap(),
            profile: ProtocolProfile::compiled_default().unwrap(),
            client_info: "fixture-mac".into(),
            user_agent: "fixture-agent".into(),
            url_bag: Dictionary::new(),
        };
        let headers = client.plist_headers(None);
        assert_eq!(headers[CONTENT_TYPE], client.profile.plist_content_type);
        assert_eq!(headers["Accept"], headers[CONTENT_TYPE]);
        assert_eq!(headers["X-Mme-Client-Info"], "fixture-mac");
        let sms =
            client.build_gsa_json_headers("1", "fixture", None, None, &HeaderMap::new(), true);
        assert_eq!(sms[CONTENT_TYPE], client.profile.sms_content_type);
        let get =
            client.build_gsa_json_headers("1", "fixture", None, None, &HeaderMap::new(), false);
        assert!(!get.contains_key(CONTENT_TYPE));
        assert_eq!(get["Accept"], sms[CONTENT_TYPE]);
    }

    #[test]
    fn parses_trusted_phone_numbers_array_and_push_modes() {
        let payload = serde_json::json!({
            "trustedPhoneNumbers": [
                {
                    "id": 2,
                    "nonFTEU": true,
                    "pushMode": "sms",
                    "numberWithDialCode": "+7 ••• ••• ••45",
                    "lastTwoDigits": "45"
                },
                {
                    "id": 3,
                    "pushMode": "voice",
                    "obfuscatedNumber": "••• ••• •07"
                },
                {
                    "id": 4,
                    "lastTwoDigits": "99"
                }
            ]
        });
        let phones = parse_trusted_phones(&payload);
        assert_eq!(phones.len(), 3);
        assert_eq!(phones[0].id, 2);
        assert_eq!(phones[0].display, "+7 ••• ••• ••45");
        assert_eq!(phones[0].push_mode, "sms");
        assert_eq!(phones[1].id, 3);
        assert_eq!(phones[1].display, "••• ••• •07");
        assert_eq!(phones[1].push_mode, "voice");
        assert_eq!(phones[2].id, 4);
        assert_eq!(phones[2].display, "•••• 99");
        assert_eq!(phones[2].push_mode, "sms");
    }

    #[test]
    fn phone_choice_never_guesses_an_unconfirmed_number() {
        let phone = TrustedPhoneNumber {
            id: 7,
            display: "fixture".to_owned(),
            push_mode: "sms".to_owned(),
        };
        assert!(resolve_phone_choice(&[], None).is_err());
        assert!(resolve_phone_choice(std::slice::from_ref(&phone), Some(1)).is_err());
        assert!(matches!(resolve_phone_choice(&[phone], None), Ok((7, _))));
    }

    fn sms_fixture() -> Result<(GrandSlamClient, PendingTwoFactor), Box<dyn std::error::Error>> {
        let client = GrandSlamClient {
            http: reqwest::Client::builder()
                .retry(reqwest::retry::never())
                .timeout(std::time::Duration::from_secs(2))
                .no_proxy()
                .build()?,
            profile: ProtocolProfile::compiled_default()?,
            client_info: String::new(),
            user_agent: String::new(),
            url_bag: Dictionary::new(),
        };
        let pending = PendingTwoFactor {
            apple_id: "test@example.invalid".to_owned(),
            password: SecretString::new("fixture".to_owned()),
            adsid: String::new(),
            gs_idms_token: String::new(),
            client_info: String::new(),
            user_agent: String::new(),
            url_bag: Dictionary::new(),
            anisette_binding: None,
            method: TwoFactorMethod::TrustedDevice,
            trusted_phones: vec![TrustedPhoneNumber {
                id: 1,
                display: "fixture".to_owned(),
                push_mode: "sms".to_owned(),
            }],
            selected_phone_id: None,
            selected_phone_mode: "sms".to_owned(),
            scnt: None,
            apple_session_id: None,
        };
        Ok((client, pending))
    }

    #[tokio::test]
    async fn sms_already_sent_by_apple_waits_for_an_explicit_resend()
    -> Result<(), Box<dyn std::error::Error>> {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let (client, mut pending) = sms_fixture()?;
        pending.trusted_phones.clear();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let (resend, wait_for_resend) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let mut line = String::new();
            let (stream, _) = listener.accept().await?;
            let mut reader = BufReader::new(stream);
            reader.read_line(&mut line).await?;
            assert!(line.starts_with("GET /auth "));
            let body =
                r#"{"trustedPhoneNumbers":[{"id":4},{"id":7}],"trustedPhoneNumber":{"id":7}}"#;
            reader.get_mut().write_all(format!(
                "HTTP/1.1 201 Created\r\nscnt: fixture-scnt\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ).as_bytes()).await?;
            drop(reader);
            let mut wait_for_resend = wait_for_resend;
            tokio::select! {
                biased;
                request = listener.accept() => {
                    request?;
                    return Err(std::io::Error::other("201 caused an automatic second request"));
                }
                resend = &mut wait_for_resend => {
                    resend.map_err(std::io::Error::other)?;
                }
            }
            let (stream, _) = listener.accept().await?;
            let mut reader = BufReader::new(stream);
            line.clear();
            reader.read_line(&mut line).await?;
            assert!(line.starts_with("PUT /verify/phone "));
            reader
                .get_mut()
                .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
                .await?;
            Ok::<_, std::io::Error>(())
        });
        let auth = format!("{base}/auth");
        let send = format!("{base}/verify/phone");
        client
            .request_sms_2fa_code_at(&auth, &send, &mut pending, None, &HeaderMap::new())
            .await?;
        assert_eq!(pending.method, TwoFactorMethod::Sms);
        assert_eq!(pending.selected_phone_id, Some(7));
        assert_eq!(pending.scnt.as_deref(), Some("fixture-scnt"));
        resend
            .send(())
            .map_err(|()| std::io::Error::other("The resend fixture stopped"))?;
        client
            .request_sms_2fa_code_at(&auth, &send, &mut pending, Some(4), &HeaderMap::new())
            .await?;
        assert_eq!(pending.selected_phone_id, Some(4));
        server.await??;
        Ok(())
    }

    #[tokio::test]
    async fn sms_precondition_response_does_not_send_again()
    -> Result<(), Box<dyn std::error::Error>> {
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let endpoint = format!("http://{}/verify/phone", listener.local_addr()?);
        let respond = tokio::spawn(async move {
            let (stream, _) = listener.accept().await?;
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            reader.read_line(&mut line).await?;
            assert!(line.starts_with("PUT /verify/phone "));
            let mut length = 0;
            loop {
                line.clear();
                if reader.read_line(&mut line).await? == 0 || line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap_or_default();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).await?;
            let body =
                r#"{"trustedPhoneNumbers":[{"id":2,"pushMode":"sms","lastTwoDigits":"12"}]}"#;
            reader.get_mut().write_all(format!(
                "HTTP/1.1 412 Precondition Failed\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ).as_bytes()).await?;
            Ok::<_, std::io::Error>(listener)
        });
        let (client, mut pending) = sms_fixture()?;
        let Err(error) = client
            .request_sms_2fa_code_at(&endpoint, &endpoint, &mut pending, None, &HeaderMap::new())
            .await
        else {
            return Err(std::io::Error::other("412 is not a successful delivery").into());
        };
        assert!(error.message.contains("412"));
        assert!(!error.retryable);
        assert!(matches!(
            resolve_phone_choice(&pending.trusted_phones, None),
            Ok((2, _))
        ));
        assert_eq!(pending.method, TwoFactorMethod::TrustedDevice);
        assert!(
            tokio::time::timeout(
                std::time::Duration::from_millis(50),
                respond.await??.accept()
            )
            .await
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn parses_single_trusted_phone_fallback() {
        let payload = serde_json::json!({
            "trustedPhoneNumber": {
                "id": 1,
                "numberWithDialCode": "+1 (•••) •••-••12",
                "pushMode": "sms"
            }
        });
        let phones = parse_trusted_phones(&payload);
        assert_eq!(phones.len(), 1);
        assert_eq!(phones[0].id, 1);
        assert_eq!(phones[0].display, "+1 (•••) •••-••12");
    }

    #[test]
    fn trusted_phone_parser_skips_invalid_entries_and_keeps_the_valid_id() {
        let payload = serde_json::json!({
            "trustedPhoneNumbers": [
                {"pushMode": "sms", "lastTwoDigits": "42"},
                {"id": "9", "lastTwoDigits": "84"},
                {"id": 12, "lastTwoDigits": "00"}
            ]
        });
        let phones = parse_trusted_phones(&payload);
        assert_eq!(phones.len(), 1);
        assert_eq!(phones[0].id, 12);
        assert_eq!(phones[0].display, "•••• 00");
        assert!(resolve_phone_choice(&phones, Some(9)).is_err());
        assert!(matches!(
            resolve_phone_choice(&phones, Some(12)),
            Ok((12, _))
        ));
    }

    #[test]
    fn extracts_apple_service_error_message() {
        let body =
            r#"{"serviceErrors":[{"code":"-21669","message":"Incorrect verification code."}]}"#;
        assert_eq!(
            extract_apple_service_error(body).as_deref(),
            Some("Incorrect verification code. (code -21669)")
        );
    }

    #[test]
    fn decrypt_apptoken_gcm_round_trip() -> Result<(), Box<dyn std::error::Error>> {
        type Aes256Gcm16 = AesGcm<Aes256, aes::cipher::typenum::U16>;
        let sk = [0x42u8; 32];
        let iv = [0x11u8; 16];
        let key = aes_gcm::Key::<Aes256Gcm16>::try_from(sk.as_slice())?;
        let cipher = Aes256Gcm16::new(&key);
        let nonce = Nonce::<aes::cipher::typenum::U16>::try_from(iv.as_slice())?;
        for header in [b"XYZ", b"GSA"] {
            let mut ct = b"hello-xcode-token".to_vec();
            cipher
                .encrypt_in_place(&nonce, header, &mut ct)
                .map_err(|e| format!("encrypt failed: {e}"))?;
            let mut blob = Vec::new();
            blob.extend_from_slice(header);
            blob.extend_from_slice(&iv);
            blob.extend_from_slice(&ct);
            let dec = decrypt_apptoken_gcm(&blob, &sk)?;
            assert_eq!(dec, b"hello-xcode-token");
        }
        Ok(())
    }
    #[test]
    fn service_retry_delay_grows_and_is_bounded() {
        assert_eq!(service_retry_delay(0, 0), Duration::from_millis(250));
        assert_eq!(service_retry_delay(1, 50), Duration::from_millis(550));
        assert_eq!(service_retry_delay(10, 1_000), Duration::from_millis(1_100));
    }

    #[test]
    fn srp_iteration_bounds_do_not_wrap() {
        assert!(matches!(bounded_srp_iterations(15_000), Ok(15_000)));
        assert!(matches!(bounded_srp_iterations(500_000), Ok(500_000)));
        assert!(bounded_srp_iterations(500_001).is_err());
        assert!(bounded_srp_iterations(0).is_err());
        assert!(bounded_srp_iterations(-1).is_err());
    }
}
