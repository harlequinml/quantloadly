//! Apple Developer Services QH65B2 client (teams, devices, certs/CSR, App IDs, provisioning profiles)
//! and App ID quota calculation.

use base64::{Engine as _, engine::general_purpose::STANDARD};
use chrono::{DateTime, Utc};
use plist::{Dictionary, Value};
use ql_types::{ErrorCode, QlError, SecretString};
use rcgen::{CertificateParams, DistinguishedName, DnType, KeyPair, PublicKeyData};
use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderValue};
use rsa::RsaPrivateKey;
use rsa::pkcs8::{EncodePrivateKey, LineEnding};
use serde::{Deserialize, Serialize};
use tracing::info;
use uuid::Uuid;
use x509_certificate::X509Certificate;

use crate::errors::map_apple_error;
use crate::gsa::AuthenticatedSession;
use crate::profile::{ProtocolProfile, apple_http_builder, read_response_body, validate_apple_url};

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

/// Apple Developer Services (`developerservices2.apple.com/services/QH65B2/`) client.
pub struct DeveloperClient {
    http: reqwest::Client,
    session: AuthenticatedSession,
}

impl DeveloperClient {
    pub fn new(session: AuthenticatedSession) -> Result<Self, QlError> {
        let http = apple_http_builder().build().map_err(|e| {
            QlError::new(
                ErrorCode::AppleGrandSlamUnavailable,
                format!("failed creating DeveloperClient HTTP: {e}"),
                true,
            )
        })?;
        Ok(Self { http, session })
    }

    async fn send_qh65b2(
        &self,
        endpoint: &str,
        extra_body: Dictionary,
        anisette_headers: &HeaderMap,
    ) -> Result<Dictionary, QlError> {
        let url = format!(
            "https://developerservices2.apple.com/services/QH65B2/{endpoint}.action?clientId=XABBG36SBA"
        );
        let _ = validate_apple_url(&url)?;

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

        let xcode_version = ProtocolProfile::compiled_default()?.xcode_version;

        let content_type = crate::claim_for(
            crate::RequestClass::DeveloperServices,
            crate::AnisetteOrigin::Mac,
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
        if let Ok(v) = HeaderValue::from_str(&xcode_version) {
            headers.insert("X-Xcode-Version", v);
        }
        if let Ok(v) = HeaderValue::from_str(&self.session.xcode_token) {
            headers.insert("X-Apple-GS-Token", v);
        }
        if let Ok(v) = HeaderValue::from_str(&self.session.adsid) {
            headers.insert("X-Apple-I-Identity-Id", v);
        }
        if let Ok(v) = HeaderValue::from_str(&self.session.client_info) {
            headers.insert("X-Mme-Client-Info", v);
        }
        headers.insert("Connection", HeaderValue::from_static("close"));

        let resp = self
            .http
            .post(&url)
            .headers(headers)
            .body(xml_buf)
            .send()
            .await
            .map_err(|e| {
                QlError::new(
                    ErrorCode::AppleGrandSlamUnavailable,
                    format!("Developer Services {endpoint} failed: {e}"),
                    true,
                )
            })?;

        let status = resp.status();
        let bytes = read_response_body(resp, ErrorCode::AppleGrandSlamUnavailable).await?;
        if !status.is_success() {
            let text = String::from_utf8_lossy(&bytes);
            let preview = if text.to_ascii_lowercase().contains("<html") {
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
                status.as_u16() == 503,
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
        Ok(dict)
    }

    pub async fn list_teams(&self, anisette: &HeaderMap) -> Result<Vec<DeveloperTeam>, QlError> {
        let resp = self
            .send_qh65b2("listTeams", Dictionary::new(), anisette)
            .await?;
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
                let is_paid = d
                    .get("type")
                    .and_then(Value::as_string)
                    .is_some_and(|t| t != "Individual" && !t.is_empty());
                out.push(DeveloperTeam {
                    team_id: team_id.to_owned(),
                    name,
                    is_paid,
                });
            }
        }
        Ok(out)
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

    /// Registers `bundle_id` as an App ID if needed and downloads a fresh `.mobileprovision`.
    pub async fn ensure_app_id_and_profile(
        &self,
        team_id: &str,
        app_name: &str,
        bundle_id: &str,
        anisette: &HeaderMap,
    ) -> Result<ProvisioningProfileResult, QlError> {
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
                    .collect();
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
                let added = self.send_qh65b2("ios/addAppId", add_req, anisette).await?;
                remaining_app_ids = quota_after_add(remaining_app_ids, &added);
                added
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
                    })?
                    .to_owned()
            }
        };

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
            if cert.validity_not_before() > now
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

fn development_certificate_conflict(err: &QlError) -> bool {
    let message = err.message.to_ascii_lowercase();
    message.contains("pending certificate request")
        || (message.contains("already have") && message.contains("development certificate"))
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
}
