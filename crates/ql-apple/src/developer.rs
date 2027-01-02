//! Apple Developer Services QH65B2 client (teams, devices, certs/CSR, App IDs, provisioning profiles)
//! and App ID quota calculation.

use base64::{Engine as _, engine::general_purpose::STANDARD};
use chrono::{DateTime, Duration, Utc};
use plist::{Dictionary, Value};
use ql_types::{ErrorCode, QlError, SecretString};
use rand::Rng;
use rcgen::{CertificateParams, DistinguishedName, DnType, KeyPair, PublicKeyData};
use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderValue};
use rsa::RsaPrivateKey;
use rsa::pkcs8::{EncodePrivateKey, LineEnding};
use serde::{Deserialize, Serialize};
use tracing::{info, warn};
use uuid::Uuid;
use x509_certificate::X509Certificate;

use crate::errors::{is_transient_http_status, map_apple_error, map_apple_http_error};
use crate::gsa::AuthenticatedSession;
use crate::profile::{
    ProtocolProfile, apple_http_builder, connection_error, read_response_body, service_retry_delay,
    validate_apple_url,
};

pub const FREE_ACCOUNT_MAX_APP_IDS_7D: usize = 10;
pub const FREE_ACCOUNT_MAX_ACTIVE_APPS: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeveloperTeam {
    pub team_id: String,
    pub name: String,
    pub is_paid: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppIdQuota {
    pub remaining: Option<usize>,
    pub used_in_window: usize,
    pub max_in_window: Option<usize>,
    pub as_of: DateTime<Utc>,
    pub is_estimated: bool,
}

#[derive(Debug, Clone)]
pub struct IssuedCertificate {
    pub cert_der: Vec<u8>,
    pub private_key_pem: SecretString,
    pub serial_number: String,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevelopmentCertificateInfo {
    pub serial_number: String,
    pub name: String,
    pub machine_name: Option<String>,
    pub expiration_date: Option<String>,
    pub status: Option<String>,
    pub certificate_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ProvisioningProfileResult {
    pub encoded_profile: Vec<u8>,
    pub remaining_app_ids: Option<i64>,
}

/// Computes `N App IDs Remaining` for free (10 per rolling 7 days) vs paid (unlimited) accounts.
#[must_use]
pub fn compute_app_id_quota(
    used_in_7d_window: usize,
    is_paid: bool,
    as_of: DateTime<Utc>,
    is_estimated: bool,
) -> AppIdQuota {
    if is_paid {
        AppIdQuota {
            remaining: None,
            used_in_window: used_in_7d_window,
            max_in_window: None,
            as_of,
            is_estimated,
        }
    } else {
        AppIdQuota {
            remaining: Some(FREE_ACCOUNT_MAX_APP_IDS_7D.saturating_sub(used_in_7d_window)),
            used_in_window: used_in_7d_window,
            max_in_window: Some(FREE_ACCOUNT_MAX_APP_IDS_7D),
            as_of,
            is_estimated,
        }
    }
}

const SERVICES: &str = "https://developerservices2.apple.com/services/QH65B2";
/// Registering an App ID or a certificate can take Apple longer than a login step.
const ANSWER_LIMIT: std::time::Duration = std::time::Duration::from_secs(45);
const RETRY_PAUSE: std::time::Duration = std::time::Duration::from_secs(2);
/// Marks a request that ended without an answer, so that its effect is unknown.
const NO_ANSWER: &str = "NO_ANSWER";

fn service_url(services: &str, endpoint: &str) -> String {
    format!("{services}/{endpoint}.action?clientId=XABBG36SBA")
}

fn answer_lost(error: &QlError) -> bool {
    error.raw_code.as_deref() == Some(NO_ANSWER)
}

fn changes_nothing(endpoint: &str) -> bool {
    let name = endpoint.rsplit('/').next().unwrap_or(endpoint);
    name.starts_with("list") || name.starts_with("download")
}

/// Apple Developer Services (`developerservices2.apple.com/services/QH65B2/`) client.
pub struct DeveloperClient {
    http: reqwest::Client,
    profile: ProtocolProfile,
    session: AuthenticatedSession,
}

impl DeveloperClient {
    pub fn new(session: AuthenticatedSession) -> Result<Self, QlError> {
        let profile = ProtocolProfile::active()?;
        let http = apple_http_builder()
            .retry(reqwest::retry::never())
            .build()
            .map_err(|e| {
                QlError::new(
                    ErrorCode::AppleGrandSlamUnavailable,
                    format!("failed creating DeveloperClient HTTP: {e}"),
                    true,
                )
            })?;
        Ok(Self {
            http,
            profile,
            session,
        })
    }

    pub(crate) async fn send_qh65b2(
        &self,
        endpoint: &str,
        extra_body: Dictionary,
        anisette_headers: &HeaderMap,
    ) -> Result<Dictionary, QlError> {
        let url = service_url(SERVICES, endpoint);
        let _ = validate_apple_url(&url)?;
        self.send_qh65b2_at(&url, endpoint, extra_body, anisette_headers)
            .await
    }

    /// Sends a request. One that changes nothing is sent once more if its answer got lost.
    async fn send_qh65b2_at(
        &self,
        url: &str,
        endpoint: &str,
        body: Dictionary,
        anisette_headers: &HeaderMap,
    ) -> Result<Dictionary, QlError> {
        let first = self
            .send_once_at(url, endpoint, body.clone(), anisette_headers)
            .await;
        match first {
            Err(error) if answer_lost(&error) && changes_nothing(endpoint) => {
                warn!(%error, "no answer from Developer Services; asking once more");
                tokio::time::sleep(RETRY_PAUSE).await;
                self.send_once_at(url, endpoint, body, anisette_headers)
                    .await
            }
            other => other,
        }
    }

    async fn send_once_at(
        &self,
        url: &str,
        endpoint: &str,
        extra_body: Dictionary,
        anisette_headers: &HeaderMap,
    ) -> Result<Dictionary, QlError> {
        let mut body = Dictionary::new();
        body.insert(
            "clientId".to_owned(),
            Value::String("XABBG36SBA".to_owned()),
        );
        body.insert(
            "protocolVersion".to_owned(),
            Value::String("QH65B2".to_owned()),
        );
        body.insert(
            "requestId".to_owned(),
            Value::String(Uuid::new_v4().to_string().to_uppercase()),
        );
        body.insert(
            "userLocale".to_owned(),
            Value::Array(vec![Value::String("en_US".to_owned())]),
        );
        for (k, v) in extra_body {
            body.insert(k, v);
        }

        let mut xml_buf = Vec::new();
        plist::to_writer_xml(&mut xml_buf, &body).map_err(|e| {
            QlError::new(
                ErrorCode::Internal,
                format!("plist encode error: {e}"),
                false,
            )
        })?;

        let content_type = crate::claim_for(
            crate::RequestClass::DeveloperServices,
            crate::AnisetteOrigin::advertised(&self.session.client_info, &self.session.user_agent),
        )
        .content_type;
        let mut headers = anisette_headers.clone();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
        headers.insert("Accept", HeaderValue::from_static(content_type));
        headers.insert("Accept-Language", HeaderValue::from_static("en-us"));
        headers.insert("User-Agent", HeaderValue::from_static("Xcode"));
        headers.insert(
            "X-Apple-App-Info",
            HeaderValue::from_static("com.apple.gs.xcode.auth"),
        );
        if let Ok(v) = HeaderValue::from_str(&self.profile.xcode_version) {
            headers.insert("X-Xcode-Version", v);
        }
        if let Ok(v) = HeaderValue::from_str(&self.session.xcode_token) {
            headers.insert("X-Apple-GS-Token", v);
        }
        if let Ok(v) = HeaderValue::from_str(&self.session.adsid) {
            headers.insert("X-Apple-I-Identity-Id", v);
        }
        if let Ok(v) = HeaderValue::from_str(
            self.profile
                .xcode_identity(&self.session.client_info, &self.session.user_agent)
                .0,
        ) {
            headers.insert("X-Mme-Client-Info", v);
        }
        headers.insert("Connection", HeaderValue::from_static("close"));

        let max_attempts = usize::from(self.profile.max_503_retries.min(3)) + 1;
        for attempt in 0..max_attempts {
            let resp = self
                .http
                .post(url)
                .timeout(ANSWER_LIMIT)
                .headers(headers.clone())
                .body(xml_buf.clone())
                .send()
                .await
                .map_err(|e| {
                    QlError::new(
                        ErrorCode::AppleGrandSlamUnavailable,
                        format!(
                            "Developer Services {endpoint} failed: {}",
                            connection_error(&e)
                        ),
                        true,
                    )
                    .with_raw_code(NO_ANSWER)
                })?;

            let status = resp.status();
            let bytes = read_response_body(resp, ErrorCode::AppleGrandSlamUnavailable)
                .await
                .map_err(|error| {
                    if error.retryable {
                        error.with_raw_code(NO_ANSWER)
                    } else {
                        error
                    }
                })?;
            if status.as_u16() == 503 && attempt + 1 < max_attempts {
                let jitter_ms = rand::thread_rng().gen_range(0..=100);
                warn!("Developer Services returned HTTP 503; retrying after a backoff");
                tokio::time::sleep(service_retry_delay(attempt, jitter_ms)).await;
                continue;
            }
            if !status.is_success() {
                let text = String::from_utf8_lossy(&bytes);
                let is_html = text.to_ascii_lowercase().contains("<html");
                if status.as_u16() == 403 && is_html {
                    return Err(map_apple_http_error(403, true));
                }
                let preview = if is_html {
                    String::new()
                } else {
                    let single: String = text
                        .chars()
                        .map(|c| if c.is_whitespace() { ' ' } else { c })
                        .take(160)
                        .collect();
                    let trimmed = single.trim();
                    if trimmed.is_empty() {
                        String::new()
                    } else {
                        format!(": {trimmed}")
                    }
                };
                return Err(QlError::new(
                    ErrorCode::AppleGrandSlamUnavailable,
                    format!(
                        "Developer Services {endpoint} HTTP {}{preview}",
                        status.as_u16()
                    ),
                    is_transient_http_status(status.as_u16()),
                ));
            }

            let dict: Dictionary = plist::from_bytes(&bytes).map_err(|e| {
                QlError::new(
                    ErrorCode::AppleGrandSlamUnavailable,
                    format!("invalid Developer Services plist: {e}"),
                    false,
                )
            })?;
            if let Some(rc) = dict.get("resultCode").and_then(Value::as_signed_integer)
                && rc != 0
            {
                let msg = dict
                    .get("userString")
                    .or_else(|| dict.get("resultString"))
                    .and_then(Value::as_string)
                    .unwrap_or("Apple Developer Services error");
                return Err(map_apple_error(rc, msg));
            }
            return Ok(dict);
        }

        Err(map_apple_http_error(503, false))
    }

    pub async fn list_teams(&self, anisette: &HeaderMap) -> Result<Vec<DeveloperTeam>, QlError> {
        let resp = self
            .send_qh65b2("listTeams", Dictionary::new(), anisette)
            .await?;
        Ok(parse_teams(&resp))
    }

    pub async fn ensure_device_registered(
        &self,
        team_id: &str,
        device_name: &str,
        udid: &str,
        anisette: &HeaderMap,
    ) -> Result<(), QlError> {
        let mut req = Dictionary::new();
        req.insert("teamId".to_owned(), Value::String(team_id.to_owned()));
        let list = self
            .send_qh65b2("ios/listDevices", req.clone(), anisette)
            .await?;
        if contains_device(&list, udid) {
            return Ok(());
        }

        info!("Registering target iOS device with Apple Developer Services");
        let mut add = req.clone();
        add.insert("name".to_owned(), Value::String(device_name.to_owned()));
        add.insert("deviceNumber".to_owned(), Value::String(udid.to_owned()));
        if let Err(error) = self.send_qh65b2("ios/addDevice", add, anisette).await {
            // Another installer or an interrupted response may have registered it.
            if !self
                .send_qh65b2("ios/listDevices", req, anisette)
                .await
                .is_ok_and(|response| contains_device(&response, udid))
            {
                return Err(error);
            }
        }
        Ok(())
    }

    /// Looks up the team certificate for the supplied key, issuing one only when allowed.
    /// Callers must persist generated keys before allowing Apple to issue a certificate.
    pub async fn issue_development_certificate(
        &self,
        team_id: &str,
        key_pem: &SecretString,
        allow_issuance: bool,
        anisette: &HeaderMap,
    ) -> Result<IssuedCertificate, QlError> {
        let key_pair = KeyPair::from_pem(key_pem.expose()).map_err(certificate_error)?;
        let public_key = key_pair.der_bytes();
        let mut list_req = Dictionary::new();
        list_req.insert("teamId".to_owned(), Value::String(team_id.to_owned()));
        let initial_list = self
            .send_qh65b2("ios/listAllDevelopmentCerts", list_req.clone(), anisette)
            .await?;
        let mut available = find_matching_cert(&initial_list, key_pem, public_key, Utc::now());
        if available.is_none()
            && initial_list
                .get("certificates")
                .and_then(Value::as_array)
                .is_some_and(|certificates| !certificates.is_empty())
        {
            available = self
                .download_matching_development_certificate(&list_req, key_pem, public_key, anisette)
                .await;
        }
        if let Some(available) = available {
            info!("Reusing existing Apple Development certificate");
            return Ok(available);
        }

        if !allow_issuance {
            return Err(QlError::new(
                ErrorCode::AppleDevelopmentCertificateUnavailable,
                "The .p12 private key does not match a current development certificate for the selected Apple Developer team.",
                false,
            ));
        }

        let mut params = CertificateParams::default();
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, "Quantloadly");
        params.distinguished_name = dn;
        let csr = params.serialize_request(&key_pair).map_err(|e| {
            QlError::new(
                ErrorCode::Internal,
                format!("CSR generation failed: {e}"),
                false,
            )
        })?;
        let csr_pem = csr.pem().map_err(|e| {
            QlError::new(
                ErrorCode::Internal,
                format!("CSR PEM encode failed: {e}"),
                false,
            )
        })?;

        let mut submit_req = Dictionary::new();
        submit_req.insert("teamId".to_owned(), Value::String(team_id.to_owned()));
        submit_req.insert("csrContent".to_owned(), Value::String(csr_pem));
        submit_req.insert(
            "machineName".to_owned(),
            Value::String("Quantloadly".to_owned()),
        );
        submit_req.insert(
            "machineId".to_owned(),
            Value::String(Uuid::new_v4().to_string().to_uppercase()),
        );

        let submission = self
            .send_qh65b2("ios/submitDevelopmentCSR", submit_req, anisette)
            .await;
        if let Err(err) = &submission
            && !err.retryable
            && !development_certificate_conflict(err)
        {
            return Err(err.clone());
        }

        // A concurrent or interrupted submission can still have succeeded on Apple's side.
        let listed = self
            .send_qh65b2("ios/listAllDevelopmentCerts", list_req.clone(), anisette)
            .await;
        if let Ok(issued) = &listed
            && let Some(cert) = find_matching_cert(issued, key_pem, public_key, Utc::now())
        {
            return Ok(cert);
        }
        if let Some(cert) = self
            .download_matching_development_certificate(&list_req, key_pem, public_key, anisette)
            .await
        {
            return Ok(cert);
        }
        submission.map_err(|err| {
            if development_certificate_conflict(&err) {
                QlError {
                    code: ErrorCode::AppleDevelopmentCertificateUnavailable,
                    message: "Apple requires the existing signing identity for this team, or a certificate request is pending. Import the matching .p12 in Settings. If you no longer have the private key, manage the certificate or pending request in Xcode or your Apple Developer account.".to_owned(),
                    retryable: false,
                    ..err
                }
            } else {
                err
            }
        })?;
        listed?;
        Err(QlError::new(
            ErrorCode::AppleDevelopmentCertificateUnavailable,
            "Apple has not returned a valid certificate for the saved signing key. Wait for the request to finish, then try again.",
            false,
        ))
    }

    async fn download_matching_development_certificate(
        &self,
        list_req: &Dictionary,
        key_pem: &SecretString,
        public_key: &[u8],
        anisette: &HeaderMap,
    ) -> Option<IssuedCertificate> {
        let response = self
            .send_qh65b2("ios/downloadDevelopmentCert", list_req.clone(), anisette)
            .await
            .ok()?;
        find_matching_cert(&response, key_pem, public_key, Utc::now())
    }

    /// Registers an App ID. If the answer gets lost, Apple may still have registered it, so the list
    /// is checked before the one further try: a free account has only ten App IDs a week.
    async fn add_app_id(
        &self,
        services: &str,
        request: Dictionary,
        bundle_id: &str,
        remaining: Option<i64>,
        anisette: &HeaderMap,
    ) -> Result<(String, Option<i64>), QlError> {
        const ADD: &str = "ios/addAppId";
        const LIST: &str = "ios/listAppIds";
        let url = service_url(services, ADD);
        let mut added = self
            .send_qh65b2_at(&url, ADD, request.clone(), anisette)
            .await;
        if let Err(error) = &added
            && answer_lost(error)
        {
            warn!(%error, "the answer to an App ID registration got lost; checking the list");
            tokio::time::sleep(RETRY_PAUSE).await;
            let mut team = Dictionary::new();
            if let Some(id) = request.get("teamId") {
                team.insert("teamId".to_owned(), id.clone());
            }
            let Ok(list) = self
                .send_qh65b2_at(&service_url(services, LIST), LIST, team, anisette)
                .await
            else {
                return Err(error.clone());
            };
            if let Some(id) = registered_id(&list, bundle_id)? {
                return Ok((id, quota_after_add(remaining, &list)));
            }
            added = self.send_qh65b2_at(&url, ADD, request, anisette).await;
        }
        let added = added?;
        let id = added
            .get("appId")
            .and_then(Value::as_dictionary)
            .and_then(|d| d.get("appIdId"))
            .and_then(Value::as_string)
            .ok_or_else(|| {
                QlError::new(
                    ErrorCode::AppleGrandSlamUnavailable,
                    "addAppId response missing appIdId",
                    false,
                )
            })?;
        Ok((id.to_owned(), quota_after_add(remaining, &added)))
    }

    /// Registers `bundle_id` as an App ID if needed and downloads a fresh `.mobileprovision`.
    pub async fn ensure_app_id_and_profile(
        &self,
        team_id: &str,
        app_name: &str,
        bundle_id: &str,
        anisette: &HeaderMap,
        groups: &[String],
    ) -> Result<ProvisioningProfileResult, QlError> {
        crate::groups::validate(groups)?;
        let mut list_req = Dictionary::new();
        list_req.insert("teamId".to_owned(), Value::String(team_id.to_owned()));
        let list_resp = self
            .send_qh65b2("ios/listAppIds", list_req, anisette)
            .await?;
        let mut remaining_app_ids = list_resp
            .get("availableQuantity")
            .and_then(Value::as_signed_integer);

        let existing_id = registered_id(&list_resp, bundle_id)?;

        let app_id_id = match existing_id {
            Some(id) => id,
            None => {
                let clean_name: String = app_name
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric() || *c == ' ')
                    .take(40)
                    .collect::<String>()
                    .trim()
                    .to_owned();
                let mut add_req = Dictionary::new();
                add_req.insert("teamId".to_owned(), Value::String(team_id.to_owned()));
                add_req.insert("identifier".to_owned(), Value::String(bundle_id.to_owned()));
                add_req.insert(
                    "name".to_owned(),
                    Value::String(if clean_name.is_empty() {
                        "Quantloadly App".to_owned()
                    } else {
                        clean_name
                    }),
                );
                let (id, remaining) = self
                    .add_app_id(SERVICES, add_req, bundle_id, remaining_app_ids, anisette)
                    .await?;
                remaining_app_ids = remaining;
                id
            }
        };

        self.assign_groups(team_id, &app_id_id, groups, anisette)
            .await?;
        let mut prof_req = Dictionary::new();
        prof_req.insert("teamId".to_owned(), Value::String(team_id.to_owned()));
        prof_req.insert("appIdId".to_owned(), Value::String(app_id_id));
        let prof_resp = self
            .send_qh65b2("ios/downloadTeamProvisioningProfile", prof_req, anisette)
            .await?;
        let prof_dict = prof_resp
            .get("provisioningProfile")
            .and_then(Value::as_dictionary)
            .ok_or_else(|| {
                QlError::new(
                    ErrorCode::AppleGrandSlamUnavailable,
                    "downloadTeamProvisioningProfile missing provisioningProfile",
                    false,
                )
            })?;
        let encoded_profile = prof_dict
            .get("encodedProfile")
            .and_then(Value::as_data)
            .ok_or_else(|| {
                QlError::new(
                    ErrorCode::AppleGrandSlamUnavailable,
                    "provisioningProfile missing encodedProfile data",
                    false,
                )
            })?
            .to_vec();
        Ok(ProvisioningProfileResult {
            encoded_profile,
            remaining_app_ids,
        })
    }

    pub async fn list_development_certificates(
        &self,
        team_id: &str,
        anisette: &HeaderMap,
    ) -> Result<Vec<DevelopmentCertificateInfo>, QlError> {
        let mut req = Dictionary::new();
        req.insert("teamId".to_owned(), Value::String(team_id.to_owned()));
        let resp = self
            .send_qh65b2("ios/listAllDevelopmentCerts", req, anisette)
            .await?;
        Ok(parse_development_certificates(&resp))
    }

    pub async fn revoke_development_certificate(
        &self,
        team_id: &str,
        serial_number: &str,
        anisette: &HeaderMap,
    ) -> Result<(), QlError> {
        let serial = serial_number.trim();
        if serial.is_empty() {
            return Err(QlError::new(
                ErrorCode::IpcProtocolError,
                "certificate serial number is required",
                false,
            ));
        }
        let mut req = Dictionary::new();
        req.insert("teamId".to_owned(), Value::String(team_id.to_owned()));
        req.insert("serialNumber".to_owned(), Value::String(serial.to_owned()));
        let _ = self
            .send_qh65b2("ios/revokeDevelopmentCert", req, anisette)
            .await?;
        Ok(())
    }
}

// Never treat an incomplete list or a malformed matching row as permission to allocate.
fn registered_id(response: &Dictionary, bundle: &str) -> Result<Option<String>, QlError> {
    let invalid = || {
        QlError::new(
            ErrorCode::AppleGrandSlamUnavailable,
            "Unable to verify existing App IDs for this team. Retry before registering an ID.",
            true,
        )
    };
    let ids = response
        .get("appIds")
        .and_then(Value::as_array)
        .ok_or_else(invalid)?;
    for entry in ids {
        let row = entry.as_dictionary().ok_or_else(invalid)?;
        let id = row
            .get("identifier")
            .and_then(Value::as_string)
            .ok_or_else(invalid)?;
        if id.eq_ignore_ascii_case(bundle) {
            return row
                .get("appIdId")
                .and_then(Value::as_string)
                .filter(|id| !id.is_empty())
                .map(|id| Some(id.to_owned()))
                .ok_or_else(invalid);
        }
    }
    Ok(None)
}

fn quota_after_add(previous: Option<i64>, response: &Dictionary) -> Option<i64> {
    response
        .get("availableQuantity")
        .and_then(Value::as_signed_integer)
        .or_else(|| previous.map(|remaining| remaining.saturating_sub(1)))
        .map(|remaining| remaining.max(0))
}

pub fn generate_development_key() -> Result<SecretString, QlError> {
    let mut rng = rand::thread_rng();
    let key = RsaPrivateKey::new(&mut rng, 2048).map_err(certificate_error)?;
    let pem = key
        .to_pkcs8_pem(LineEnding::LF)
        .map_err(certificate_error)?;
    Ok(SecretString::new(pem.to_string()))
}

fn contains_device(response: &Dictionary, udid: &str) -> bool {
    response
        .get("devices")
        .and_then(Value::as_array)
        .is_some_and(|devices| {
            devices
                .iter()
                .filter_map(Value::as_dictionary)
                .any(|device| {
                    device
                        .get("deviceNumber")
                        .and_then(Value::as_string)
                        .is_some_and(|registered| registered.eq_ignore_ascii_case(udid))
                })
        })
}

fn find_matching_cert(
    response: &Dictionary,
    key_pem: &SecretString,
    public_key: &[u8],
    now: DateTime<Utc>,
) -> Option<IssuedCertificate> {
    response
        .get("certificates")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .chain(response.get("certificate"))
        .find_map(|value| {
            let item = value.as_dictionary()?;
            let der = match item.get("certContent")? {
                Value::Data(data) => data.clone(),
                Value::String(encoded) => STANDARD.decode(encoded).ok()?,
                _ => return None,
            };
            let cert = X509Certificate::from_der(&der).ok()?;
            let expires_at = cert.validity_not_after();
            if cert.validity_not_before() > now + Duration::minutes(5)
                || expires_at <= now
                || cert.public_key_data().as_ref() != public_key
            {
                return None;
            }
            let serial = item
                .get("serialNumber")
                .or_else(|| item.get("serialNum"))
                .and_then(Value::as_string)
                .unwrap_or_default();
            Some(IssuedCertificate {
                cert_der: der,
                private_key_pem: key_pem.clone(),
                serial_number: serial.to_owned(),
                expires_at,
            })
        })
}

pub fn parse_development_certificates(response: &Dictionary) -> Vec<DevelopmentCertificateInfo> {
    response
        .get("certificates")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .chain(response.get("certificate"))
        .filter_map(|value| {
            let item = value.as_dictionary()?;
            let serial_number = item
                .get("serialNumber")
                .or_else(|| item.get("serialNum"))
                .and_then(Value::as_string)
                .map(str::trim)
                .filter(|s| !s.is_empty())?
                .to_owned();
            let name = item
                .get("name")
                .or_else(|| item.get("certName"))
                .and_then(Value::as_string)
                .unwrap_or("iOS Development")
                .to_owned();
            let machine_name = item
                .get("machineName")
                .and_then(Value::as_string)
                .map(str::to_owned);
            let expiration_date = item.get("expirationDate").and_then(|v| match v {
                Value::String(s) => Some(s.clone()),
                Value::Date(d) => {
                    Some(DateTime::<Utc>::from(std::time::SystemTime::from(*d)).to_rfc3339())
                }
                _ => None,
            });
            let status = item
                .get("statusString")
                .or_else(|| item.get("status"))
                .and_then(Value::as_string)
                .map(str::to_owned)
                .or_else(|| {
                    item.get("statusCode")
                        .and_then(Value::as_signed_integer)
                        .map(|code| code.to_string())
                });
            let certificate_id = item
                .get("certificateId")
                .and_then(Value::as_string)
                .map(str::to_owned);
            Some(DevelopmentCertificateInfo {
                serial_number,
                name,
                machine_name,
                expiration_date,
                status,
                certificate_id,
            })
        })
        .collect()
}

fn development_certificate_conflict(err: &QlError) -> bool {
    let message = err.message.to_ascii_lowercase();
    message.contains("pending certificate request")
        || (message.contains("already have") && message.contains("development certificate"))
}

fn parse_teams(resp: &Dictionary) -> Vec<DeveloperTeam> {
    let arr = resp
        .get("teams")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut out = Vec::new();
    for item in arr {
        if let Some(d) = item.as_dictionary()
            && let Some(team_id) = d.get("teamId").and_then(Value::as_string)
        {
            let name = d
                .get("name")
                .and_then(Value::as_string)
                .unwrap_or("Personal Team")
                .to_owned();
            out.push(DeveloperTeam {
                team_id: team_id.to_owned(),
                name,
                is_paid: team_is_paid(d),
            });
        }
    }
    out
}

fn team_is_paid(team: &Dictionary) -> bool {
    if let Some(team_type) = team.get("type").and_then(Value::as_string)
        && !team_type.is_empty()
        && !team_type.eq_ignore_ascii_case("Individual")
    {
        return true;
    }

    let Some(memberships) = team.get("memberships").and_then(Value::as_array) else {
        return false;
    };

    memberships
        .iter()
        .filter_map(Value::as_dictionary)
        .any(|m| {
            let status_active = m
                .get("status")
                .and_then(Value::as_string)
                .is_none_or(|s| s.eq_ignore_ascii_case("active"));
            if !status_active {
                return false;
            }
            let name = m
                .get("name")
                .and_then(Value::as_string)
                .unwrap_or_default()
                .to_ascii_lowercase();
            if name.contains("free") {
                return false;
            }
            let has_paid_product = m
                .get("membershipProductId")
                .and_then(Value::as_string)
                .is_some_and(|id| !id.is_empty() && !id.to_ascii_lowercase().contains("free"));
            name.contains("developer program")
                || name.contains("apple developer")
                || name.contains("enterprise")
                || has_paid_product
        })
}

fn certificate_error(error: impl std::fmt::Display) -> QlError {
    QlError::new(
        ErrorCode::Internal,
        format!("Development signing key: {error}"),
        false,
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn existing_registration_wins_even_when_quota_is_zero() {
        let mut response = Dictionary::new();
        response.insert("availableQuantity".into(), Value::Integer(0.into()));
        assert!(registered_id(&response, "org.example").is_err());
        let mut row = Dictionary::new();
        row.insert("identifier".into(), Value::String("org.example".into()));
        response.insert(
            "appIds".into(),
            Value::Array(vec![Value::Dictionary(row.clone())]),
        );
        assert!(registered_id(&response, "org.example").is_err());
        row.insert("appIdId".into(), Value::String("existing".into()));
        response.insert("appIds".into(), Value::Array(vec![Value::Dictionary(row)]));
        assert_eq!(
            registered_id(&response, "ORG.EXAMPLE").unwrap().as_deref(),
            Some("existing")
        );
        assert_eq!(registered_id(&response, "org.new").unwrap(), None);
    }

    #[test]
    fn registering_an_app_id_uses_the_returned_quota_or_spends_one() {
        let mut response = Dictionary::new();
        assert_eq!(quota_after_add(Some(5), &response), Some(4));
        assert_eq!(quota_after_add(Some(0), &response), Some(0));
        assert_eq!(quota_after_add(None, &response), None);
        response.insert("availableQuantity".to_owned(), Value::Integer(2.into()));
        assert_eq!(quota_after_add(Some(5), &response), Some(2));
    }

    #[test]
    fn free_account_quota_clamps_at_zero() {
        let q = compute_app_id_quota(2, false, Utc::now(), false);
        assert_eq!(q.remaining, Some(8));
        let q_full = compute_app_id_quota(12, false, Utc::now(), false);
        assert_eq!(q_full.remaining, Some(0));
    }

    #[test]
    fn paid_account_has_unlimited_app_ids() {
        let q = compute_app_id_quota(25, true, Utc::now(), false);
        assert_eq!(q.remaining, None);
    }

    #[test]
    fn recognizes_the_development_certificate_conflict_without_conflating_other_errors() {
        let conflict = QlError::new(
            ErrorCode::AppleGrandSlamUnavailable,
            "You already have a current iOS Development certificate or a pending certificate request.",
            false,
        );
        assert!(development_certificate_conflict(&conflict));
        assert!(!development_certificate_conflict(&map_apple_error(
            7460,
            "App ID limit reached"
        )));
    }

    #[test]
    fn selects_only_a_matching_current_certificate() {
        let key = generate_development_key().unwrap();
        let kp = KeyPair::from_pem(key.expose()).unwrap();
        let public_key = kp.der_bytes();
        let cert = CertificateParams::default().self_signed(&kp).unwrap();
        let cert_der = cert.der().to_vec();

        let mut cert_dict = Dictionary::new();
        cert_dict.insert("certContent".to_owned(), Value::Data(cert_der.clone()));
        cert_dict.insert(
            "serialNumber".to_owned(),
            Value::String("ABC123".to_owned()),
        );
        let mut resp = Dictionary::new();
        resp.insert(
            "certificates".to_owned(),
            Value::Array(vec![Value::Dictionary(cert_dict)]),
        );

        let current = Utc::now();
        let matched = find_matching_cert(&resp, &key, public_key, current).unwrap();
        assert_eq!(matched.cert_der, cert_der);
        assert_eq!(matched.serial_number, "ABC123");
        assert!(find_matching_cert(&resp, &key, public_key, matched.expires_at).is_none());
        let other_key = KeyPair::generate().unwrap();
        assert!(find_matching_cert(&resp, &key, other_key.der_bytes(), current).is_none());

        let mut downloaded = Dictionary::new();
        downloaded.insert(
            "certContent".to_owned(),
            Value::String(STANDARD.encode(&cert_der)),
        );
        resp.remove("certificates");
        resp.insert("certificate".to_owned(), Value::Dictionary(downloaded));
        assert_eq!(
            find_matching_cert(&resp, &key, public_key, current)
                .unwrap()
                .cert_der,
            cert_der
        );
        assert!(find_matching_cert(&resp, &key, other_key.der_bytes(), current).is_none());
    }

    #[test]
    fn list_teams_distinguishes_free_paid_individual_and_organization() {
        let mut free_team = Dictionary::new();
        free_team.insert("teamId".to_owned(), Value::String("FREE1".to_owned()));
        free_team.insert("name".to_owned(), Value::String("Free User".to_owned()));
        free_team.insert("type".to_owned(), Value::String("Individual".to_owned()));
        let mut free_mem = Dictionary::new();
        free_mem.insert(
            "name".to_owned(),
            Value::String("iOS Free Provisioning".to_owned()),
        );
        free_mem.insert("platform".to_owned(), Value::String("iOS".to_owned()));
        free_mem.insert("status".to_owned(), Value::String("active".to_owned()));
        free_team.insert(
            "memberships".to_owned(),
            Value::Array(vec![Value::Dictionary(free_mem)]),
        );

        let mut paid_ind = Dictionary::new();
        paid_ind.insert("teamId".to_owned(), Value::String("PAID1".to_owned()));
        paid_ind.insert("name".to_owned(), Value::String("Paid Solo".to_owned()));
        paid_ind.insert("type".to_owned(), Value::String("Individual".to_owned()));
        let mut paid_mem = Dictionary::new();
        paid_mem.insert(
            "name".to_owned(),
            Value::String("Apple Developer Program".to_owned()),
        );
        paid_mem.insert(
            "membershipProductId".to_owned(),
            Value::String("ADP-001".to_owned()),
        );
        paid_mem.insert("status".to_owned(), Value::String("active".to_owned()));
        paid_ind.insert(
            "memberships".to_owned(),
            Value::Array(vec![Value::Dictionary(paid_mem)]),
        );

        let mut org_team = Dictionary::new();
        org_team.insert("teamId".to_owned(), Value::String("ORG1".to_owned()));
        org_team.insert("name".to_owned(), Value::String("Acme Inc".to_owned()));
        org_team.insert(
            "type".to_owned(),
            Value::String("Company/Organization".to_owned()),
        );

        let mut resp = Dictionary::new();
        resp.insert(
            "teams".to_owned(),
            Value::Array(vec![
                Value::Dictionary(free_team),
                Value::Dictionary(paid_ind),
                Value::Dictionary(org_team),
            ]),
        );

        let teams = parse_teams(&resp);
        assert_eq!(teams.len(), 3);
        assert!(!teams[0].is_paid);
        assert!(teams[1].is_paid);
        assert!(teams[2].is_paid);
    }

    #[tokio::test]
    async fn rate_limits_and_server_faults_are_retryable() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let cases = [
            (429, true),
            (500, true),
            (502, true),
            (504, true),
            (400, false),
        ];
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for (status, _) in cases {
                let (stream, _) = listener.accept().await.unwrap();
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                while reader.read_line(&mut line).await.unwrap() > 0 {
                    if line == "\r\n" {
                        break;
                    }
                    line.clear();
                }
                let response = format!(
                    "HTTP/1.1 {status} Fixture\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                reader
                    .get_mut()
                    .write_all(response.as_bytes())
                    .await
                    .unwrap();
            }
        });
        let client = DeveloperClient {
            http: apple_http_builder()
                .https_only(false)
                .no_proxy()
                .retry(reqwest::retry::never())
                .build()
                .unwrap(),
            profile: ProtocolProfile::compiled_default().unwrap(),
            session: AuthenticatedSession {
                apple_id: "test@example.com".to_owned(),
                adsid: "adsid".to_owned(),
                gs_idms_token: "gs".to_owned(),
                xcode_token: "xcode".to_owned(),
                client_info: "ci".to_owned(),
                user_agent: "ua".to_owned(),
            },
        };
        let url = format!("http://{addr}/listTeams");
        for (status, retryable) in cases {
            let error = client
                .send_qh65b2_at(&url, "listTeams", Dictionary::new(), &HeaderMap::new())
                .await
                .unwrap_err();
            assert_eq!(error.code, ErrorCode::AppleGrandSlamUnavailable);
            assert_eq!(error.retryable, retryable, "HTTP {status}");
        }
        server.await.unwrap();
    }

    #[tokio::test]
    async fn retries_503_once_and_maps_html_403_to_edge_rejected() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for attempt in 0..2 {
                let (stream, _) = listener.accept().await.unwrap();
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                while reader.read_line(&mut line).await.unwrap() > 0 {
                    if line == "\r\n" {
                        break;
                    }
                    line.clear();
                }
                let body = "<plist version=\"1.0\"><dict><key>resultCode</key><integer>0</integer><key>teams</key><array/></dict></plist>";
                let response = if attempt == 0 {
                    "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned()
                } else {
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                };
                reader
                    .get_mut()
                    .write_all(response.as_bytes())
                    .await
                    .unwrap();
            }

            let (stream, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            while reader.read_line(&mut line).await.unwrap() > 0 {
                if line == "\r\n" {
                    break;
                }
                line.clear();
            }
            let html = "<html><body>Access Denied</body></html>";
            let forbidden = format!(
                "HTTP/1.1 403 Forbidden\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
                html.len()
            );
            reader
                .get_mut()
                .write_all(forbidden.as_bytes())
                .await
                .unwrap();
        });

        let client = DeveloperClient {
            http: apple_http_builder()
                .https_only(false)
                .no_proxy()
                .retry(reqwest::retry::never())
                .build()
                .unwrap(),
            profile: ProtocolProfile::compiled_default().unwrap(),
            session: AuthenticatedSession {
                apple_id: "test@example.com".to_owned(),
                adsid: "adsid".to_owned(),
                gs_idms_token: "gs".to_owned(),
                xcode_token: "xcode".to_owned(),
                client_info: "ci".to_owned(),
                user_agent: "ua".to_owned(),
            },
        };
        let url = format!("http://{addr}/listTeams");
        let ok = client
            .send_qh65b2_at(&url, "listTeams", Dictionary::new(), &HeaderMap::new())
            .await
            .unwrap();
        assert_eq!(
            ok.get("resultCode").and_then(Value::as_signed_integer),
            Some(0)
        );

        let err = client
            .send_qh65b2_at(&url, "listTeams", Dictionary::new(), &HeaderMap::new())
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::AppleEdgeRejected);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn lists_and_revokes_development_certificates_over_http() {
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let mut captured_bodies = Vec::new();
            for idx in 0..2 {
                let (stream, _) = listener.accept().await.unwrap();
                let mut reader = BufReader::new(stream);
                let mut content_length = 0usize;
                let mut line = String::new();
                while reader.read_line(&mut line).await.unwrap() > 0 {
                    if line == "\r\n" {
                        break;
                    }
                    if let Some((name, val)) = line.split_once(':')
                        && name.trim().eq_ignore_ascii_case("content-length")
                    {
                        content_length = val.trim().parse().unwrap_or(0);
                    }
                    line.clear();
                }
                let mut body_buf = vec![0u8; content_length];
                if content_length > 0 {
                    reader.read_exact(&mut body_buf).await.unwrap();
                }
                captured_bodies.push(String::from_utf8_lossy(&body_buf).into_owned());

                let body = if idx == 0 {
                    "<plist version=\"1.0\"><dict><key>resultCode</key><integer>0</integer><key>certificates</key><array><dict><key>serialNumber</key><string>ABC123</string><key>name</key><string>Apple Development: Test</string><key>machineName</key><string>Mac</string><key>statusString</key><string>Issued</string><key>certificateId</key><string>CERTID1</string><key>expirationDate</key><string>2027-01-01T00:00:00Z</string></dict></array></dict></plist>"
                } else {
                    "<plist version=\"1.0\"><dict><key>resultCode</key><integer>0</integer></dict></plist>"
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                reader
                    .get_mut()
                    .write_all(response.as_bytes())
                    .await
                    .unwrap();
            }
            captured_bodies
        });

        let client = DeveloperClient {
            http: apple_http_builder()
                .https_only(false)
                .no_proxy()
                .retry(reqwest::retry::never())
                .build()
                .unwrap(),
            profile: ProtocolProfile::compiled_default().unwrap(),
            session: AuthenticatedSession {
                apple_id: "test@example.com".to_owned(),
                adsid: "adsid".to_owned(),
                gs_idms_token: "gs".to_owned(),
                xcode_token: "xcode".to_owned(),
                client_info: "ci".to_owned(),
                user_agent: "ua".to_owned(),
            },
        };

        let list_resp = client
            .send_qh65b2_at(
                &format!("http://{addr}/listAllDevelopmentCerts"),
                "ios/listAllDevelopmentCerts",
                {
                    let mut d = Dictionary::new();
                    d.insert("teamId".into(), Value::String("TEAM1".into()));
                    d
                },
                &HeaderMap::new(),
            )
            .await
            .unwrap();
        let certs = parse_development_certificates(&list_resp);
        assert_eq!(certs.len(), 1);
        assert_eq!(certs[0].serial_number, "ABC123");
        assert_eq!(certs[0].machine_name.as_deref(), Some("Mac"));
        assert_eq!(certs[0].certificate_id.as_deref(), Some("CERTID1"));

        client
            .send_qh65b2_at(
                &format!("http://{addr}/revokeDevelopmentCert"),
                "ios/revokeDevelopmentCert",
                {
                    let mut d = Dictionary::new();
                    d.insert("teamId".into(), Value::String("TEAM1".into()));
                    d.insert("serialNumber".into(), Value::String("ABC123".into()));
                    d
                },
                &HeaderMap::new(),
            )
            .await
            .unwrap();

        let err = client
            .revoke_development_certificate("TEAM1", "   ", &HeaderMap::new())
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::IpcProtocolError);

        let bodies = server.await.unwrap();
        assert!(bodies[1].contains("TEAM1"));
        assert!(bodies[1].contains("ABC123"));
    }

    /// Answers each connection with the next body, or closes it without an answer.
    async fn developer_fixture(
        answers: Vec<Option<&'static str>>,
    ) -> (
        DeveloperClient,
        String,
        tokio::task::JoinHandle<Vec<String>>,
    ) {
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let services = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let mut asked = Vec::new();
            for answer in answers {
                let (stream, _) = listener.accept().await.unwrap();
                let mut reader = BufReader::new(stream);
                let mut request = String::new();
                reader.read_line(&mut request).await.unwrap();
                let path = request.split(' ').nth(1).unwrap();
                asked.push(path.split(['/', '.']).nth(2).unwrap().to_owned());
                let mut length = 0;
                let mut line = String::new();
                while reader.read_line(&mut line).await.unwrap() > 2 {
                    if let Some((name, value)) = line.split_once(':')
                        && name.eq_ignore_ascii_case("content-length")
                    {
                        length = value.trim().parse().unwrap();
                    }
                    line.clear();
                }
                reader.read_exact(&mut vec![0; length]).await.unwrap();
                if let Some(rows) = answer {
                    let body = format!(
                        "<plist version=\"1.0\"><dict><key>resultCode</key><integer>0</integer>{rows}</dict></plist>"
                    );
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let stream = reader.get_mut();
                    stream.write_all((head + &body).as_bytes()).await.unwrap();
                }
            }
            asked
        });
        let client = DeveloperClient {
            http: apple_http_builder()
                .https_only(false)
                .no_proxy()
                .retry(reqwest::retry::never())
                .build()
                .unwrap(),
            profile: ProtocolProfile::compiled_default().unwrap(),
            session: AuthenticatedSession {
                apple_id: "test@example.com".to_owned(),
                adsid: "adsid".to_owned(),
                gs_idms_token: "gs".to_owned(),
                xcode_token: "xcode".to_owned(),
                client_info: "ci".to_owned(),
                user_agent: "ua".to_owned(),
            },
        };
        (client, services, server)
    }

    #[tokio::test]
    async fn a_lost_app_id_answer_never_registers_the_id_twice() {
        const LISTED: &str = "<key>availableQuantity</key><integer>9</integer><key>appIds</key><array><dict><key>identifier</key><string>com.example.app</string><key>appIdId</key><string>LISTED</string></dict></array>";
        const EMPTY: &str = "<key>appIds</key><array/>";
        const ADDED: &str = "<key>appId</key><dict><key>appIdId</key><string>ADDED</string></dict>";

        let cases = [
            (vec![Some(ADDED)], Some("ADDED"), vec!["addAppId"]),
            (
                vec![None, Some(LISTED)],
                Some("LISTED"),
                vec!["addAppId", "listAppIds"],
            ),
            (
                vec![None, Some(EMPTY), Some(ADDED)],
                Some("ADDED"),
                vec!["addAppId", "listAppIds", "addAppId"],
            ),
            (
                vec![None, Some(EMPTY), None],
                None,
                vec!["addAppId", "listAppIds", "addAppId"],
            ),
            (
                vec![None, None, None],
                None,
                vec!["addAppId", "listAppIds", "listAppIds"],
            ),
        ];
        for (answers, expected, asked) in cases {
            let (client, services, server) = developer_fixture(answers).await;
            let result = client
                .add_app_id(
                    &services,
                    Dictionary::new(),
                    "com.example.app",
                    Some(10),
                    &HeaderMap::new(),
                )
                .await;
            assert_eq!(server.await.unwrap(), asked);
            match expected {
                Some(id) => assert_eq!(result.unwrap(), (id.to_owned(), Some(9))),
                None => {
                    let error = result.unwrap_err();
                    assert!(error.retryable);
                    assert!(error.message.contains("without an answer"), "{error:?}");
                    assert!(!error.message.contains("http"), "{error:?}");
                }
            }
        }
    }

    #[tokio::test]
    async fn only_requests_that_change_nothing_are_repeated() {
        for (endpoint, asked) in [
            ("ios/listDevices", 2),
            ("ios/downloadTeamProvisioningProfile", 2),
            ("ios/submitDevelopmentCSR", 1),
            ("ios/revokeDevelopmentCert", 1),
        ] {
            let (client, services, server) = developer_fixture(vec![None; asked]).await;
            let url = service_url(&services, endpoint);
            let error = client
                .send_qh65b2_at(&url, endpoint, Dictionary::new(), &HeaderMap::new())
                .await
                .unwrap_err();
            assert!(answer_lost(&error), "{error:?}");
            assert_eq!(server.await.unwrap().len(), asked, "{endpoint}");
        }
    }
}
