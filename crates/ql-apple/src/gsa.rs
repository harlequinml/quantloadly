//! Clean-room Apple GrandSlam SRP-6a, 2FA (trusted device + SMS), and `com.apple.gs.xcode.auth` client.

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
use srp::groups::G2048;
use tracing::{debug, info, warn};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::errors::{
    after_password, codes_locked, identity_may_be_replaced, locked_account, map_apple_error,
    map_apple_http_error, refused_before_password, verification_refused,
};
use crate::profile::{
    ProtocolProfile, apple_http_builder, read_response_text, service_retry_delay,
    validate_apple_url,
};

const URL_BAG_ENDPOINT: &str = "https://gsa.apple.com/grandslam/GsService2/lookup";
const GSA_AUTH_URL: &str = "https://gsa.apple.com/auth";
const GSA_VERIFY_PHONE_URL: &str = "https://gsa.apple.com/auth/verify/phone";
const GSA_VERIFY_PHONE_CODE_URL: &str = "https://gsa.apple.com/auth/verify/phone/securitycode";

/// Name and bundle identifier of the client. Since 2026-12-25 Apple answers a login request
/// that names no app with `-20970`, the code for wrong account details.
pub const CLIENT_APP_NAME: &str = "Quantloadly";
const CLIENT_BUNDLE_ID: &str = "com.quantloadly.app";

/// Placeholder serial number for registering a machine identity, and only for that. Other
/// clients report that without it Apple refuses most new identities (`-29004`), and that since
/// 2027-01-01 a login request that carries it is answered with `-20970`, as if the account
/// details were wrong. Someone who believes that answer repeats a correct password until Apple
/// locks the account.
pub const CLIENT_SERIAL_NUMBER: &str = "C02000000000";

/// Adds the headers that name the client to a GrandSlam request.
fn insert_client_app(headers: &mut HeaderMap) {
    headers.insert(
        "X-Apple-Client-App-Name",
        HeaderValue::from_static(CLIENT_APP_NAME),
    );
    headers.insert(
        "X-Apple-I-Client-Bundle-Id",
        HeaderValue::from_static(CLIENT_BUNDLE_ID),
    );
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
    /// Why the last requested SMS was not sent. The challenge stays open for another way to
    /// confirm.
    pub sms_error: Option<QlError>,
    /// Apple accepts only a code sent to a phone number.
    pub sms_required: bool,
    /// Apple pushed a code to the trusted devices during the login itself.
    pub code_pushed: bool,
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
        let profile = ProtocolProfile::active()?;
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
                    format!(
                        "URL bag lookup failed: {}",
                        crate::profile::connection_error(&e)
                    ),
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

    fn plist_headers(&self, extra_headers: Option<HeaderMap>) -> Result<HeaderMap, QlError> {
        let mut headers = HeaderMap::new();
        let mime = header_value(&self.profile.plist_content_type, "Content-Type")?;
        headers.insert(CONTENT_TYPE, mime.clone());
        headers.insert("Accept", mime);
        headers.insert(
            "X-Mme-Client-Info",
            header_value(&self.client_info, "X-Mme-Client-Info")?,
        );
        headers.insert("User-Agent", header_value(&self.user_agent, "User-Agent")?);
        headers.insert(
            "X-Xcode-Version",
            header_value(&self.profile.xcode_version, "X-Xcode-Version")?,
        );
        headers.insert(
            "X-Apple-App-Info",
            HeaderValue::from_static("com.apple.gs.xcode.auth"),
        );
        insert_client_app(&mut headers);
        headers.insert("Connection", HeaderValue::from_static("close"));
        if let Some(extra) = extra_headers {
            for (k, v) in extra {
                if let Some(name) = k {
                    headers.insert(name, v);
                }
            }
        }

        Ok(headers)
    }

    pub async fn post_plist(
        &self,
        url: &str,
        body: &Dictionary,
        extra_headers: Option<HeaderMap>,
    ) -> Result<Dictionary, QlError> {
        let _ = validate_apple_url(url)?;
        self.send_plist(url, body, extra_headers, self.busy_retries())
            .await
    }

    fn busy_retries(&self) -> usize {
        usize::from(self.profile.max_503_retries.min(3))
    }

    async fn send_plist(
        &self,
        url: &str,
        body: &Dictionary,
        extra_headers: Option<HeaderMap>,
        retries: usize,
    ) -> Result<Dictionary, QlError> {
        let mut xml_buf = Vec::new();
        plist::to_writer_xml(&mut xml_buf, body).map_err(|e| {
            QlError::new(
                ErrorCode::Internal,
                format!("plist encode error: {e}"),
                false,
            )
        })?;

        let headers = self.plist_headers(extra_headers)?;

        let max_attempts = retries + 1;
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
                        format!(
                            "Apple request failed: {}",
                            crate::profile::connection_error(&e)
                        ),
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
        delivery: Option<TwoFactorMethod>,
    ) -> Result<LoginOutcome, QlError> {
        let gs_url = self.url("gsService")?;
        let _ = validate_apple_url(&gs_url)?;
        self.login_srp_at(&gs_url, apple_id, password, cpd, delivery)
            .await
    }

    async fn login_srp_at(
        &self,
        gs_url: &str,
        apple_id: &str,
        password: &SecretString,
        cpd: &Dictionary,
        delivery: Option<TwoFactorMethod>,
    ) -> Result<LoginOutcome, QlError> {
        let mut proof_sent = false;
        self.exchange_srp(gs_url, apple_id, password, cpd, delivery, &mut proof_sent)
            .await
            .map_err(|error| {
                if proof_sent {
                    after_password(error)
                } else {
                    error
                }
            })
    }

    async fn exchange_srp(
        &self,
        gs_url: &str,
        apple_id: &str,
        password: &SecretString,
        cpd: &Dictionary,
        delivery: Option<TwoFactorMethod>,
        proof_sent: &mut bool,
    ) -> Result<LoginOutcome, QlError> {
        let srp_client = srp::Client::<G2048, Sha256>::new_with_options(false);
        let (a, a_pub) = full_length_ephemeral(&srp_client);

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

        let resp1 = self
            .send_plist(gs_url, &req1, None, self.busy_retries())
            .await?;
        check_gsa_status(&resp1)
            .map_err(|error| refused_before_password(identity_may_be_replaced(error)))?;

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
        if sp != "s2k" && sp != "s2k_fo" {
            return Err(QlError::new(
                ErrorCode::AppleGrandSlamUnavailable,
                format!("unsupported Apple SRP password protocol '{sp}'"),
                false,
            ));
        }

        let b_pub = normalize_srp_server_ephemeral(b_pub)?;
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
        drop(a);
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

        // Apple may have checked the password even if it answers with an error, so the proof is
        // never sent twice.
        *proof_sent = true;
        let resp2 = self.send_plist(gs_url, &req2, None, 0).await?;
        check_gsa_status(&resp2)?;

        let m2 = get_data(&resp2, "M2")?;
        let session_key = verifier.verify_server(m2).map_err(|e| {
            QlError::new(
                ErrorCode::AppleInvalidCredentials,
                format!("Apple server proof M2 mismatch: {e}"),
                false,
            )
        })?;

        let spd_enc = get_data(&resp2, "spd")?;
        let spd_dec = Zeroizing::new(decrypt_spd_cbc(session_key, spd_enc)?);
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
            let pending = PendingTwoFactor {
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
                    delivery.unwrap_or_else(|| {
                        if self
                            .profile
                            .two_factor_order
                            .first()
                            .is_some_and(|m| m == "sms")
                        {
                            TwoFactorMethod::Sms
                        } else {
                            TwoFactorMethod::TrustedDevice
                        }
                    })
                },
                trusted_phones: Vec::new(),
                selected_phone_id: None,
                selected_phone_mode: "sms".to_owned(),
                scnt: None,
                apple_session_id: None,
                sms_error: None,
                sms_required,
                code_pushed: hsc == Some(409),
            };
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

    /// Asks Apple for the first code of a new challenge, the way `pending.method` says.
    ///
    /// Pass headers made after the login: their one-time password must not repeat the one that
    /// the login already used.
    pub async fn deliver_first_code(
        &self,
        pending: &mut PendingTwoFactor,
        anisette_http_headers: &HeaderMap,
    ) -> Result<(), QlError> {
        if pending.method == TwoFactorMethod::Sms {
            info!("Apple ID requires 2FA; opening phone challenge");
            let Err(error) = self
                .request_sms_2fa_code(pending, None, anisette_http_headers)
                .await
            else {
                return Ok(());
            };
            let push_url = if pending.sms_required || pending.code_pushed {
                None
            } else {
                self.url("trustedDeviceSecondaryAuth").ok()
            };
            return self
                .keep_challenge_without_sms(
                    pending,
                    error,
                    push_url.as_deref(),
                    anisette_http_headers,
                )
                .await;
        }
        if !pending.code_pushed {
            let push_url = self.url("trustedDeviceSecondaryAuth")?;
            let pushed = self
                .send_2fa_get(
                    &push_url,
                    &pending.adsid,
                    &pending.gs_idms_token,
                    anisette_http_headers,
                    None,
                )
                .await;
            match pushed {
                // The user can still read a code in the settings of the device. Ending here
                // would cost another check of the password.
                Err(error)
                    if error.code == ErrorCode::AppleTwoFactorFailed
                        && error.raw_code.is_none() =>
                {
                    warn!(%error, "could not ask trusted devices to show a code");
                }
                other => other?,
            }
        }
        info!("Apple ID requires trusted-device 2FA verification");
        Ok(())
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
    ) -> Result<HeaderMap, QlError> {
        let identity = Zeroizing::new(
            base64::engine::general_purpose::STANDARD.encode(format!("{adsid}:{gs_idms_token}")),
        );
        let mut headers = anisette_http_headers.clone();
        headers.insert(
            "X-Apple-Identity-Token",
            header_value(&identity, "X-Apple-Identity-Token")?,
        );
        headers.insert(
            "X-Mme-Client-Info",
            header_value(&self.client_info, "X-Mme-Client-Info")?,
        );
        headers.insert("User-Agent", header_value(&self.user_agent, "User-Agent")?);
        headers.insert(
            "X-Apple-App-Info",
            HeaderValue::from_static("com.apple.gs.xcode.auth"),
        );
        headers.insert(
            "X-Xcode-Version",
            header_value(&self.profile.xcode_version, "X-Xcode-Version")?,
        );
        // Other clients that sign in by SMS send both types with every request, also with GET.
        let mime = header_value(&self.profile.sms_content_type, "Content-Type")?;
        headers.insert("Accept", mime.clone());
        headers.insert(CONTENT_TYPE, mime);
        headers.insert("Accept-Language", HeaderValue::from_static("en-us"));
        insert_client_app(&mut headers);
        headers.insert("Connection", HeaderValue::from_static("close"));
        if let Some(s) = scnt {
            headers.insert("scnt", header_value(s, "scnt")?);
        }
        if let Some(sid) = apple_session_id {
            headers.insert(
                "X-Apple-ID-Session-Id",
                header_value(sid, "X-Apple-ID-Session-Id")?,
            );
        }
        Ok(headers)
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
        )?;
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
        let apple_code = apple_error_header(resp.headers());
        capture_session_headers(resp.headers(), pending);
        let body = read_response_text(resp, ErrorCode::AppleSmsUnavailable).await?;
        if !status.is_success() {
            // A refusal can still name the numbers, so that the user can choose another one.
            if let Ok(refusal) = serde_json::from_str::<serde_json::Value>(&body) {
                pending.trusted_phones = parse_trusted_phones(&refusal);
            }
            return Err(phone_step_error(
                status,
                apple_code.as_deref(),
                &body,
                "Could not load trusted phones",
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

    /// Keeps the sign-in open when Apple does not send the first SMS. The password was already
    /// accepted, and a code from an Apple device or another phone number can still confirm it.
    async fn keep_challenge_without_sms(
        &self,
        pending: &mut PendingTwoFactor,
        error: QlError,
        push_url: Option<&str>,
        anisette_http_headers: &HeaderMap,
    ) -> Result<(), QlError> {
        if error.code != ErrorCode::AppleSmsUnavailable {
            return Err(error);
        }
        warn!(%error, "Apple did not send the SMS code; keeping the 2FA challenge open");
        pending.sms_error = Some(error);
        if pending.sms_required {
            return Ok(());
        }
        pending.method = TwoFactorMethod::TrustedDevice;
        if let Some(url) = push_url
            && let Err(error) = self
                .send_2fa_get_at(
                    url,
                    &pending.adsid,
                    &pending.gs_idms_token,
                    anisette_http_headers,
                    None,
                )
                .await
        {
            // The user can still read a code in the settings of the device.
            warn!(%error, "could not ask trusted devices to show a code");
        }
        Ok(())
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
        pending.sms_error = None;
        if pending.trusted_phones.is_empty()
            && self
                .open_phone_challenge(auth_endpoint, pending, anisette_http_headers)
                .await?
        {
            return Ok(());
        }

        let (mut used_id, mut used_mode) = resolve_phone_choice(
            &pending.trusted_phones,
            requested_phone_id.or(pending.selected_phone_id),
        )?;

        let headers = self.build_gsa_json_headers(
            &pending.adsid,
            &pending.gs_idms_token,
            pending.scnt.as_deref(),
            pending.apple_session_id.as_deref(),
            anisette_http_headers,
        )?;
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
                    format!(
                        "SMS 2FA request failed: {}",
                        crate::profile::connection_error(&e)
                    ),
                    false,
                )
            })?;
        capture_session_headers(resp.headers(), pending);
        let status = resp.status();
        let apple_code = apple_error_header(resp.headers());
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
            let error = phone_step_error(
                status,
                apple_code.as_deref(),
                &body,
                "Apple rejected SMS 2FA request",
            );
            if error.code != ErrorCode::AppleSmsUnavailable {
                return Err(error);
            }
            if last_code_still_works(&body) {
                pending.sms_error = Some(error);
            } else if let Some(open_id) = open_phone_challenge_id(status, &body, used_id) {
                used_id = open_id;
            } else {
                return Err(error);
            }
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
        pending: &mut PendingTwoFactor,
        code: &str,
        anisette_http_headers: &HeaderMap,
    ) -> Result<(), QlError> {
        let _ = validate_apple_url(GSA_VERIFY_PHONE_CODE_URL)?;
        self.validate_sms_2fa_code_at(
            GSA_VERIFY_PHONE_CODE_URL,
            pending,
            code,
            anisette_http_headers,
        )
        .await
    }

    async fn validate_sms_2fa_code_at(
        &self,
        endpoint: &str,
        pending: &mut PendingTwoFactor,
        code: &str,
        anisette_http_headers: &HeaderMap,
    ) -> Result<(), QlError> {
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
        )?;
        let payload = serde_json::json!({
            "phoneNumber": { "id": phone_id },
            "mode": mode,
            "securityCode": { "code": code },
        });
        let resp = self
            .http
            .post(endpoint)
            .headers(headers)
            .json(&payload)
            .send()
            .await
            .map_err(|e| {
                QlError::new(
                    ErrorCode::AppleTwoFactorFailed,
                    format!(
                        "SMS 2FA validation request failed: {}",
                        crate::profile::connection_error(&e)
                    ),
                    true,
                )
            })?;
        capture_session_headers(resp.headers(), pending);
        let status = resp.status();
        let body = read_response_text(resp, ErrorCode::AppleGrandSlamUnavailable).await?;
        if !status.is_success() {
            return Err(code_check_error(status, &body));
        }
        if let Some((ec, em)) = extract_plist_error(&body) {
            return Err(map_apple_error(ec, &em));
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
        self.send_2fa_get_at(
            url,
            adsid,
            gs_idms_token,
            anisette_http_headers,
            security_code,
        )
        .await
    }

    async fn send_2fa_get_at(
        &self,
        url: &str,
        adsid: &str,
        gs_idms_token: &str,
        anisette_http_headers: &HeaderMap,
        security_code: Option<&str>,
    ) -> Result<(), QlError> {
        let raw_identity = Zeroizing::new(format!("{adsid}:{gs_idms_token}"));
        let identity = Zeroizing::new(
            base64::engine::general_purpose::STANDARD.encode(raw_identity.as_bytes()),
        );
        let mut headers = anisette_http_headers.clone();
        headers.insert(
            "X-Apple-Identity-Token",
            header_value(&identity, "X-Apple-Identity-Token")?,
        );
        headers.insert(
            "X-Mme-Client-Info",
            header_value(&self.client_info, "X-Mme-Client-Info")?,
        );
        headers.insert("User-Agent", header_value(&self.user_agent, "User-Agent")?);
        if let Some(c) = security_code {
            let trimmed = c.trim();
            if trimmed.is_empty() {
                return Err(QlError::new(
                    ErrorCode::AppleTwoFactorFailed,
                    "2FA verification code cannot be empty",
                    false,
                ));
            }
            headers.insert("security-code", header_value(trimmed, "security-code")?);
        }
        insert_client_app(&mut headers);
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
                    format!(
                        "2FA request failed: {}",
                        crate::profile::connection_error(&e)
                    ),
                    true,
                )
            })?;
        let status = resp.status();
        let body = read_response_text(resp, ErrorCode::AppleTwoFactorFailed).await?;
        if !status.is_success() {
            if security_code.is_some() {
                return Err(code_check_error(status, &body));
            }
            if let Some(error) = refusal_that_ends_sign_in(status, &body) {
                return Err(error);
            }
            if status.as_u16() == 401 {
                return Err(verification_refused("HTTP 401"));
            }
            return Err(QlError::new(
                ErrorCode::AppleTwoFactorFailed,
                extract_apple_service_error(&body)
                    .unwrap_or_else(|| format!("Apple rejected the 2FA request (HTTP {status})")),
                false,
            ));
        }
        if let Some((ec, em)) = extract_plist_error(&body) {
            return Err(map_apple_error(ec, &em));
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
        let (info, agent) = self
            .profile
            .xcode_identity(&self.client_info, &self.user_agent);
        let mut headers = HeaderMap::new();
        headers.insert(
            "X-Mme-Client-Info",
            header_value(info, "X-Mme-Client-Info")?,
        );
        headers.insert("User-Agent", header_value(agent, "User-Agent")?);
        let resp = self.post_plist(&gs_url, &req, Some(headers)).await?;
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

/// One key in 256 starts with a zero byte, which is dropped when it is sent. Whether Apple counts
/// that byte in the proof is not documented, and a mismatch would look like a wrong password.
fn full_length_ephemeral(client: &srp::Client<G2048, Sha256>) -> (Zeroizing<Vec<u8>>, Vec<u8>) {
    loop {
        let a = Zeroizing::new((0..32).map(|_| rand::random::<u8>()).collect::<Vec<u8>>());
        let a_pub = client.compute_public_ephemeral(&a);
        if a_pub.len() == 256 && a_pub.first() != Some(&0) {
            return (a, a_pub);
        }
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

pub fn check_gsa_status(resp: &Dictionary) -> Result<(), QlError> {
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

fn hmac_session_key(session_key: &[u8], label: &[u8]) -> Result<Zeroizing<Vec<u8>>, QlError> {
    let mut mac = <Hmac<Sha256> as HmacKeyInit>::new_from_slice(session_key)
        .map_err(|e| QlError::new(ErrorCode::Internal, format!("HMAC error: {e}"), false))?;
    mac.update(label);
    Ok(Zeroizing::new(mac.finalize().into_bytes().to_vec()))
}

fn decrypt_spd_cbc(session_key: &[u8], data: &[u8]) -> Result<Vec<u8>, QlError> {
    let key = hmac_session_key(session_key, b"extra data key:")?;
    let iv_full = hmac_session_key(session_key, b"extra data iv:")?;
    let dec = cbc::Decryptor::<Aes256>::new_from_slices(&key, &iv_full[..16]).map_err(|e| {
        QlError::new(
            ErrorCode::Internal,
            format!("AES-CBC init failed: {e}"),
            false,
        )
    })?;
    dec.decrypt_padded_vec::<Pkcs7>(data).map_err(|e| {
        QlError::new(
            ErrorCode::AppleGrandSlamUnavailable,
            format!("SPD AES-CBC decrypt failed: {e}"),
            false,
        )
    })
}

fn normalize_srp_server_ephemeral(b_pub: &[u8]) -> Result<&[u8], QlError> {
    let trimmed = if b_pub.len() == 257 && b_pub[0] == 0 {
        &b_pub[1..]
    } else {
        b_pub
    };
    if trimmed.is_empty() || trimmed.len() > 256 {
        return Err(QlError::new(
            ErrorCode::AppleGrandSlamUnavailable,
            format!(
                "Apple SRP server ephemeral B has invalid length {}",
                b_pub.len()
            ),
            false,
        ));
    }
    Ok(trimmed)
}

fn header_value(raw: &str, name: &str) -> Result<HeaderValue, QlError> {
    HeaderValue::from_str(raw).map_err(|_| {
        QlError::new(
            ErrorCode::AppleTwoFactorFailed,
            format!("Invalid HTTP header value for {name}"),
            false,
        )
    })
}

fn extract_plist_error(body: &str) -> Option<(i64, String)> {
    let trimmed = body.trim_start();
    if !trimmed.starts_with('<') {
        return None;
    }
    let dict: Dictionary = plist::from_bytes(body.as_bytes()).ok()?;
    let target = dict
        .get("Response")
        .and_then(Value::as_dictionary)
        .unwrap_or(&dict);
    let status = target
        .get("Status")
        .and_then(Value::as_dictionary)
        .unwrap_or(target);
    let ec = status
        .get("ec")
        .or_else(|| status.get("statusCode"))
        .and_then(Value::as_signed_integer)?;
    if ec == 0 {
        return None;
    }
    let em = status
        .get("em")
        .or_else(|| status.get("statusMessage"))
        .and_then(Value::as_string)
        .unwrap_or("Apple rejected the 2FA request")
        .to_owned();
    Some((ec, em))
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

/// Apple's error number, which it can send in a header when the body explains nothing.
fn apple_error_header(headers: &HeaderMap) -> Option<String> {
    headers
        .get("X-Apple-I-Ercd")?
        .to_str()
        .ok()
        .filter(|code| {
            (1..=12).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_digit() || b == b'-')
        })
        .map(str::to_owned)
}

/// A refusal after which another code or another SMS would only make things worse.
fn refusal_that_ends_sign_in(status: reqwest::StatusCode, body: &str) -> Option<QlError> {
    if let Some((code, message)) = first_service_error(body)
        && let Some(error) = locked_account(&code, &message)
    {
        return Some(error);
    }
    if code_flag(
        body,
        &[
            "tooManyCodesValidated",
            "securityCodeLocked",
            "securityCodeCooldown",
        ],
    ) {
        return Some(codes_locked());
    }
    (status == reqwest::StatusCode::TOO_MANY_REQUESTS).then(|| map_apple_http_error(429, false))
}

/// Describes a refused verification code. Only an answer about the code itself counts as a wrong
/// one; a passing fault of the service is marked as retryable.
fn code_check_error(status: reqwest::StatusCode, body: &str) -> QlError {
    if let Some(error) = refusal_that_ends_sign_in(status, body) {
        return error;
    }
    let detail = extract_apple_service_error(body);
    if detail.is_none() && matches!(status.as_u16(), 401 | 403) {
        return QlError::new(
            ErrorCode::AppleSessionExpired,
            format!(
                "Apple no longer accepts codes for this sign-in (HTTP {}). Sign in again for a new code.",
                status.as_u16()
            ),
            false,
        );
    }
    QlError::new(
        ErrorCode::AppleTwoFactorFailed,
        detail.unwrap_or_else(|| {
            format!(
                "Apple rejected the verification code (HTTP {})",
                status.as_u16()
            )
        }),
        status.is_server_error(),
    )
}

fn code_flag(body: &str, flags: &[&str]) -> bool {
    serde_json::from_str::<serde_json::Value>(body).is_ok_and(|answer| {
        flags.iter().any(|flag| {
            answer
                .get("securityCode")
                .and_then(|code| code.get(*flag))
                .and_then(serde_json::Value::as_bool)
                == Some(true)
        })
    })
}

/// Describes a refused request of the phone step. A bare HTTP 401 means that Apple did not
/// accept the login or the machine identity behind it, so repeating the request cannot help.
fn phone_step_error(
    status: reqwest::StatusCode,
    apple_code: Option<&str>,
    body: &str,
    what: &str,
) -> QlError {
    if !last_code_still_works(body)
        && let Some(error) = refusal_that_ends_sign_in(status, body)
    {
        return error;
    }
    if let Some(detail) = extract_apple_service_error(body) {
        return QlError::new(ErrorCode::AppleSmsUnavailable, detail, false);
    }
    let code = apple_code.map_or_else(String::new, |code| format!(", code {code}"));
    if status == reqwest::StatusCode::UNAUTHORIZED {
        return verification_refused(&format!("HTTP 401{code}"));
    }
    QlError::new(
        ErrorCode::AppleSmsUnavailable,
        format!("{what} (HTTP {}{code})", status.as_u16()),
        false,
    )
}

/// Whether Apple sent no new code because it sent several recently, and still accepts the last.
fn last_code_still_works(body: &str) -> bool {
    first_service_error(body).is_some_and(|(code, _)| matches!(code.as_str(), "-22979" | "-22981"))
}

/// The phone of a challenge that Apple reports as open. It answers HTTP 412 with the challenge
/// even when it did send the SMS. A listed number and an unlocked code are required, so that
/// other refusals stay errors.
fn open_phone_challenge_id(status: reqwest::StatusCode, body: &str, used_id: u64) -> Option<u64> {
    if status != reqwest::StatusCode::PRECONDITION_FAILED || first_service_error(body).is_some() {
        return None;
    }
    let answer: serde_json::Value = serde_json::from_str(body).ok()?;
    answer.get("securityCode")?.as_object()?;
    // Flags that end the sign-in have been handled before.
    let blocked = code_flag(body, &["tooManyCodesSent"]);
    let id = answer
        .get("trustedPhoneNumber")
        .and_then(parse_phone_entry)
        .map_or(used_id, |phone| phone.id);
    let listed = parse_trusted_phones(&answer)
        .iter()
        .any(|phone| phone.id == id);
    (!blocked && listed).then_some(id)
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
    // Refusals name the number as `phoneNumber`.
    ["trustedPhoneNumber", "phoneNumber"]
        .iter()
        .find_map(|key| val.get(key).and_then(parse_phone_entry))
        .into_iter()
        .collect()
}

/// Code and words of Apple's first `serviceErrors` entry. Either can be empty, but not both.
fn first_service_error(body: &str) -> Option<(String, String)> {
    let val: serde_json::Value = serde_json::from_str(body).ok()?;
    let first = val.get("serviceErrors")?.as_array()?.first()?;
    let text = |key: &str| match first.get(key) {
        Some(serde_json::Value::String(text)) => text.clone(),
        Some(serde_json::Value::Number(number)) => number.to_string(),
        _ => String::new(),
    };
    let message = Some(text("message"))
        .filter(|message| !message.is_empty())
        .unwrap_or_else(|| text("title"));
    let code = text("code");
    (!code.is_empty() || !message.is_empty()).then_some((code, message))
}

fn extract_apple_service_error(body: &str) -> Option<String> {
    let (code, message) = first_service_error(body)?;
    Some(match (code.is_empty(), message.is_empty()) {
        (true, _) => message,
        (false, true) => format!("Apple refused the request (code {code})"),
        (false, false) => format!("{message} (code {code})"),
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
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
        let headers = client.plist_headers(None).unwrap();
        assert_eq!(headers[CONTENT_TYPE], client.profile.plist_content_type);
        assert_eq!(headers["Accept"], headers[CONTENT_TYPE]);
        assert_eq!(headers["X-Mme-Client-Info"], "fixture-mac");
        let sms = client
            .build_gsa_json_headers("1", "fixture", None, None, &HeaderMap::new())
            .unwrap();
        assert_eq!(sms[CONTENT_TYPE], client.profile.sms_content_type);
        assert_eq!(sms["X-Xcode-Version"], headers["X-Xcode-Version"]);
        for named in [&headers, &sms] {
            assert_eq!(named["X-Apple-Client-App-Name"], CLIENT_APP_NAME);
            assert_eq!(named["X-Apple-I-Client-Bundle-Id"], CLIENT_BUNDLE_ID);
            assert!(!named.contains_key("X-Apple-I-SRL-NO"));
        }
        assert_eq!(sms["Accept"], sms[CONTENT_TYPE]);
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
            sms_error: None,
            sms_required: false,
            code_pushed: false,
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
    async fn a_refused_sms_keeps_the_challenge_open() -> Result<(), Box<dyn std::error::Error>> {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let server = tokio::spawn(async move {
            let refusal = r#"{"phoneNumber":{"id":3,"pushMode":"sms","lastTwoDigits":"26"},"serviceErrors":[{"code":"-28248","message":"Try again later."}]}"#;
            for (expected, status, body) in [
                ("GET /auth ", "500 Internal Server Error", refusal),
                ("GET /push ", "503 Service Unavailable", ""),
            ] {
                let (stream, _) = listener.accept().await?;
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                reader.read_line(&mut line).await?;
                assert!(line.starts_with(expected), "{line}");
                reader.get_mut().write_all(format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                ).as_bytes()).await?;
            }
            Ok::<_, std::io::Error>(())
        });
        let (client, mut pending) = sms_fixture()?;
        pending.method = TwoFactorMethod::Sms;
        pending.trusted_phones.clear();
        let headers = HeaderMap::new();
        let Err(error) = client
            .request_sms_2fa_code_at(
                &format!("{base}/auth"),
                &format!("{base}/verify/phone"),
                &mut pending,
                None,
                &headers,
            )
            .await
        else {
            return Err(std::io::Error::other("a refusal is not a delivery").into());
        };
        assert!(error.message.contains("-28248"));
        assert_eq!(pending.trusted_phones.len(), 1);
        assert_eq!(pending.trusted_phones[0].id, 3);

        // An account without Apple devices can only ask for another SMS.
        let mut sms_only = pending.clone();
        sms_only.sms_required = true;
        client
            .keep_challenge_without_sms(&mut sms_only, error.clone(), None, &headers)
            .await?;
        assert_eq!(sms_only.method, TwoFactorMethod::Sms);
        assert_eq!(sms_only.selected_phone_id, None);
        assert_eq!(sms_only.sms_error.as_ref(), Some(&error));

        // Other accounts can use a code from a device, even if the push to it fails.
        let push = format!("{base}/push");
        client
            .keep_challenge_without_sms(&mut pending, error.clone(), Some(&push), &headers)
            .await?;
        assert_eq!(pending.method, TwoFactorMethod::TrustedDevice);
        assert_eq!(pending.sms_error, Some(error));
        server.await??;

        let account_error = QlError::new(ErrorCode::AppleAccountLocked, "fixture", false);
        assert!(
            client
                .keep_challenge_without_sms(&mut pending, account_error, None, &headers)
                .await
                .is_err()
        );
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

    #[tokio::test]
    async fn a_password_proof_is_sent_once_even_if_apple_is_busy()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut init = Dictionary::new();
        let mut status = Dictionary::new();
        status.insert("ec".to_owned(), Value::Integer(0.into()));
        init.insert("Status".to_owned(), Value::Dictionary(status));
        init.insert("s".to_owned(), Value::Data(vec![7; 16]));
        init.insert("B".to_owned(), Value::Data(vec![7; 256]));
        init.insert("i".to_owned(), Value::Integer(1000.into()));
        init.insert("c".to_owned(), Value::String("cookie".to_owned()));
        init.insert("sp".to_owned(), Value::String("s2k".to_owned()));
        let mut response = Dictionary::new();
        response.insert("Response".to_owned(), Value::Dictionary(init));
        let mut body = Vec::new();
        plist::to_writer_xml(&mut body, &response)?;
        let body: &'static str = String::from_utf8(body)?.leak();

        // A third request would find nobody and fail with another error.
        let (base, server) = answer_in_turn(vec![
            ("POST ", "200 OK", body),
            ("POST ", "503 Service Unavailable", ""),
        ])
        .await?;
        let (client, pending) = sms_fixture()?;
        let login = client
            .login_srp_at(
                &base,
                &pending.apple_id,
                &pending.password,
                &Dictionary::new(),
                None,
            )
            .await;
        let error = login.err().ok_or("a busy service is not a sign-in")?;
        assert_eq!(error.raw_code.as_deref(), Some("HTTP_503"), "{error}");
        server.await??;
        Ok(())
    }

    #[test]
    fn refusals_of_a_code_are_told_apart() {
        let status = |code| reqwest::StatusCode::from_u16(code).unwrap();
        let service = |code: &str, message: &str| {
            format!(r#"{{"serviceErrors":[{{"code":"{code}","message":"{message}"}}]}}"#)
        };
        let wrong = code_check_error(status(401), &service("-21669", "Incorrect code."));
        assert_eq!(wrong.code, ErrorCode::AppleTwoFactorFailed);
        assert!(!wrong.retryable && wrong.raw_code.is_none());

        let locked = service("-20209", "This Apple Account has been locked.");
        for error in [
            code_check_error(status(401), &locked),
            phone_step_error(status(401), None, &locked, "fixture"),
        ] {
            assert_eq!(error.code, ErrorCode::AppleAccountLocked);
        }
        for flag in [
            "tooManyCodesValidated",
            "securityCodeLocked",
            "securityCodeCooldown",
        ] {
            let body = format!(r#"{{"securityCode":{{"{flag}":true}}}}"#);
            let error = code_check_error(status(412), &body);
            assert!(crate::errors::is_rate_limit(&error), "{flag}");
            let error = phone_step_error(status(412), None, &body, "fixture");
            assert!(crate::errors::is_rate_limit(&error), "{flag}");
        }
        assert!(crate::errors::is_rate_limit(&code_check_error(
            status(429),
            ""
        )));
        for code in [401, 403] {
            let error = code_check_error(status(code), "");
            assert_eq!(error.code, ErrorCode::AppleSessionExpired);
        }
        // A fault of the service is not a wrong code.
        assert!(code_check_error(status(503), "").retryable);
    }

    /// Answers one request per entry, in order.
    async fn answer_in_turn(
        answers: Vec<(&'static str, &'static str, &'static str)>,
    ) -> std::io::Result<(String, tokio::task::JoinHandle<std::io::Result<()>>)> {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let server = tokio::spawn(async move {
            for (expected, status, body) in answers {
                let (stream, _) = listener.accept().await?;
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                reader.read_line(&mut line).await?;
                assert!(line.starts_with(expected), "{line}");
                reader
                    .get_mut()
                    .write_all(
                        format!(
                            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                        .as_bytes(),
                    )
                    .await?;
            }
            Ok(())
        });
        Ok((base, server))
    }

    #[tokio::test]
    async fn a_bare_401_ends_the_challenge_and_an_explained_one_does_not()
    -> Result<(), Box<dyn std::error::Error>> {
        let explained = r#"{"serviceErrors":[{"code":"-28248","title":"Try again later."}]}"#;
        for (status, body, refused, text) in [
            ("401 Unauthorized", "", true, "HTTP 401"),
            (
                "401 Unauthorized\r\nX-Apple-I-Ercd: -22411",
                "",
                true,
                "HTTP 401, code -22411",
            ),
            (
                "401 Unauthorized",
                explained,
                false,
                "Try again later. (code -28248)",
            ),
            ("403 Forbidden", "", false, "HTTP 403"),
        ] {
            let (base, server) = answer_in_turn(vec![("GET /auth ", status, body)]).await?;
            let (client, mut pending) = sms_fixture()?;
            pending.trusted_phones.clear();
            let headers = HeaderMap::new();
            let Err(error) = client
                .request_sms_2fa_code_at(
                    &format!("{base}/auth"),
                    &format!("{base}/verify/phone"),
                    &mut pending,
                    None,
                    &headers,
                )
                .await
            else {
                return Err(std::io::Error::other("a refusal is not a delivery").into());
            };
            server.await??;
            assert_eq!(crate::errors::is_verification_refusal(&error), refused);
            assert!(error.message.contains(text), "{error}");
            let kept = client
                .keep_challenge_without_sms(&mut pending, error, None, &headers)
                .await;
            assert_eq!(kept.is_err(), refused);
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_code_already_on_its_way_can_be_entered() -> Result<(), Box<dyn std::error::Error>> {
        let open = r#"{"trustedPhoneNumbers":[{"id":1},{"id":3}],"trustedPhoneNumber":{"id":3},"securityCode":{"length":6,"securityCodeLocked":false}}"#;
        let locked = r#"{"trustedPhoneNumbers":[{"id":1}],"securityCode":{"length":6,"securityCodeLocked":true}}"#;
        let limit = r#"{"serviceErrors":[{"code":-22981,"message":"Enter the last code."}]}"#;
        for (status, body, selected, explained) in [
            ("412 Precondition Failed", open, Some(3), false),
            ("412 Precondition Failed", locked, None, false),
            ("423 Locked", limit, Some(1), true),
        ] {
            let (base, server) = answer_in_turn(vec![("PUT /phone ", status, body)]).await?;
            let endpoint = format!("{base}/phone");
            let (client, mut pending) = sms_fixture()?;
            let sent = client
                .request_sms_2fa_code_at(
                    &endpoint,
                    &endpoint,
                    &mut pending,
                    None,
                    &HeaderMap::new(),
                )
                .await;
            server.await??;
            assert_eq!(sent.is_ok(), selected.is_some(), "{body}");
            assert_eq!(pending.selected_phone_id, selected);
            assert_eq!(pending.sms_error.is_some(), explained);
        }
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
        assert_eq!(
            service_retry_delay(0, 0),
            std::time::Duration::from_millis(250)
        );
        assert_eq!(
            service_retry_delay(1, 50),
            std::time::Duration::from_millis(550)
        );
        assert_eq!(
            service_retry_delay(10, 1_000),
            std::time::Duration::from_millis(1_100)
        );
    }

    #[test]
    fn srp_iteration_bounds_do_not_wrap() {
        assert!(matches!(bounded_srp_iterations(15_000), Ok(15_000)));
        assert!(matches!(bounded_srp_iterations(500_000), Ok(500_000)));
        assert!(bounded_srp_iterations(500_001).is_err());
        assert!(bounded_srp_iterations(0).is_err());
        assert!(bounded_srp_iterations(-1).is_err());
    }

    #[test]
    fn validates_srp_server_ephemeral_length() {
        assert!(normalize_srp_server_ephemeral(&[]).is_err());
        assert_eq!(
            normalize_srp_server_ephemeral(&[1; 256]).unwrap().len(),
            256
        );
        let mut padded = vec![0u8];
        padded.extend_from_slice(&[2u8; 256]);
        assert_eq!(normalize_srp_server_ephemeral(&padded).unwrap().len(), 256);
        assert!(normalize_srp_server_ephemeral(&[1u8; 257]).is_err());
    }

    #[tokio::test]
    async fn send_2fa_get_rejects_http_200_error_plist_and_invalid_code_header()
    -> Result<(), Box<dyn std::error::Error>> {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let (client, mut pending) = sms_fixture()?;
        let empty_err = client
            .send_2fa_get_at(
                "http://127.0.0.1:1/validate",
                "1",
                "tok",
                &HeaderMap::new(),
                Some("   "),
            )
            .await
            .unwrap_err();
        assert_eq!(empty_err.code, ErrorCode::AppleTwoFactorFailed);
        let bad_err = client
            .send_2fa_get_at(
                "http://127.0.0.1:1/validate",
                "1",
                "tok",
                &HeaderMap::new(),
                Some("bad\r\ncode"),
            )
            .await
            .unwrap_err();
        assert_eq!(bad_err.code, ErrorCode::AppleTwoFactorFailed);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}/validate", listener.local_addr()?);
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await?;
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            while reader.read_line(&mut line).await? > 0 {
                if line == "\r\n" {
                    break;
                }
                line.clear();
            }
            let plist = r#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict><key>Status</key><dict><key>ec</key><integer>-21669</integer><key>em</key><string>Incorrect code</string></dict></dict></plist>"#;
            reader
                .get_mut()
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{plist}",
                        plist.len()
                    )
                    .as_bytes(),
                )
                .await?;
            Ok::<_, std::io::Error>(())
        });
        let err = client
            .send_2fa_get_at(&url, "1", "tok", &HeaderMap::new(), Some("123456"))
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::AppleTwoFactorFailed);
        server.await??;

        let listener2 = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url2 = format!("http://{}/sms", listener2.local_addr()?);
        let server2 = tokio::spawn(async move {
            let (stream, _) = listener2.accept().await?;
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            while reader.read_line(&mut line).await? > 0 {
                if line == "\r\n" {
                    break;
                }
                line.clear();
            }
            let body = r#"{"serviceErrors":[{"code":"-21669","message":"Wrong code"}]}"#;
            reader
                .get_mut()
                .write_all(
                    format!(
                        "HTTP/1.1 400 Bad Request\r\nscnt: rotated-scnt\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await?;
            Ok::<_, std::io::Error>(())
        });
        pending.selected_phone_id = Some(1);
        let err2 = client
            .validate_sms_2fa_code_at(&url2, &mut pending, "000000", &HeaderMap::new())
            .await
            .unwrap_err();
        assert_eq!(err2.code, ErrorCode::AppleTwoFactorFailed);
        assert_eq!(pending.scnt.as_deref(), Some("rotated-scnt"));
        server2.await??;
        Ok(())
    }
}
