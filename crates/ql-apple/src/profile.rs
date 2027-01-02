//! Ed25519-signed, rollback-protected, domain-allowlisted Apple `protocol-profile`.

use ed25519_dalek::{Signature, VerifyingKey};
use ql_types::{ErrorCode, QlError};
use serde::{Deserialize, Serialize};
use url::Url;

/// Maximum permitted size of a downloaded protocol profile (64 KiB).
pub const MAX_PROFILE_BYTES: usize = 64 * 1024;

/// Compiled-in default protocol profile.
///
/// The Mac identity must stay close to a current macOS release. On 2026-12-28 the login
/// endpoint answered HTTP 503 to most requests with the 10.12.6 identity of profile 1, to
/// every request that spelled the system `macOS;`, and to most that paired a current system
/// with the old user agent. Other clients report that from 2026-12-29 Apple closed the
/// connection on requests whose user agent names CFNetwork, and answered the same requests sent
/// as `akd/1.0`.
pub const DEFAULT_PROFILE_JSON: &str = r#"{
  "schema_version": 1,
  "profile_version": 3,
  "published_at": "2027-01-02T00:00:00Z",
  "mac_client_info": "<MacBookPro17,1> <Mac OS X;27.2.1;26B131> <com.apple.AuthKit/1 (com.apple.akd/1.0)>",
  "mac_user_agent": "akd/1.0",
  "android_client_info": "<Motorola;Moto G (5S) Plus> <Android;8.1.0;OPSS28.65-36-14> <com.apple.android.music/3.6.0 (com.apple.android.music/1118)>",
  "android_user_agent": "AppleAuth/1.0 (Android 8.1.0; Motorola Moto G (5S) Plus)",
  "plist_content_type": "text/xml",
  "sms_content_type": "application/json",
  "xcode_version": "27.0 (27A5218g)",
  "max_503_retries": 2,
  "two_factor_order": ["trusted_device_push", "sms"]
}"#;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolProfile {
    pub schema_version: u32,
    pub profile_version: u64,
    pub published_at: String,
    pub mac_client_info: String,
    pub mac_user_agent: String,
    pub android_client_info: String,
    pub android_user_agent: String,
    pub plist_content_type: String,
    pub sms_content_type: String,
    pub xcode_version: String,
    pub max_503_retries: u8,
    pub two_factor_order: Vec<String>,
    /// Optional RFC 3339 time after which a distributor no longer vouches for
    /// this profile. An expired profile is neither imported nor activated; the
    /// daemon then keeps the compiled-in profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
}

/// Most keys a build may pin at once: the current key plus its successors
/// during a rotation.
const MAX_PINNED_KEYS: usize = 4;

/// Parses the comma-separated hexadecimal Ed25519 public keys pinned at build time.
pub fn parse_pinned_keys(raw: &str) -> Result<Vec<VerifyingKey>, QlError> {
    let invalid = || {
        QlError::new(
            ErrorCode::ConfigInvalid,
            "Invalid protocol profile verification key",
            false,
        )
    };
    let keys = raw
        .split(',')
        .map(|part| {
            let mut key = [0; 32];
            hex::decode_to_slice(part.trim(), &mut key).map_err(|_| invalid())?;
            VerifyingKey::from_bytes(&key).map_err(|_| invalid())
        })
        .collect::<Result<Vec<_>, _>>()?;
    if keys.is_empty() || keys.len() > MAX_PINNED_KEYS {
        return Err(invalid());
    }
    Ok(keys)
}

fn pinned_keys() -> Result<Vec<VerifyingKey>, QlError> {
    parse_pinned_keys(
        option_env!("QUANTLOADLY_PROFILE_PUBLIC_KEY").ok_or_else(|| {
            QlError::new(
                ErrorCode::ConfigInvalid,
                "This build has no protocol profile verification key",
                false,
            )
        })?,
    )
}

static ACTIVE_PROFILE: std::sync::OnceLock<ProtocolProfile> = std::sync::OnceLock::new();

impl ProtocolProfile {
    pub fn active() -> Result<Self, QlError> {
        ACTIVE_PROFILE
            .get()
            .cloned()
            .map_or_else(Self::compiled_default, Ok)
    }

    pub fn verify_envelope(bytes: &[u8], current: u64) -> Result<Self, QlError> {
        Self::verify_envelope_with(bytes, &pinned_keys()?, current, chrono::Utc::now())
    }

    /// Verifies a 64-byte Ed25519 signature followed by the JSON payload
    /// against any of `keys`.
    pub fn verify_envelope_with(
        bytes: &[u8],
        keys: &[VerifyingKey],
        current: u64,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Result<Self, QlError> {
        let (sig, payload) = bytes.split_at_checked(64).ok_or_else(|| {
            QlError::new(
                ErrorCode::IpcProtocolError,
                "protocol profile envelope is shorter than its signature",
                false,
            )
        })?;
        let sig: &[u8; 64] = sig.try_into().map_err(|_| {
            QlError::new(
                ErrorCode::IpcProtocolError,
                "invalid protocol profile signature",
                false,
            )
        })?;
        Self::verify_signed_update(payload, sig, keys, current, now)
    }

    /// Fetch only from the endpoint pinned by the distributor at build time.
    /// No Apple or Anisette headers, cookies, redirects or user-provided destinations.
    pub async fn download_update() -> Result<Option<(u64, Vec<u8>)>, QlError> {
        let Some(url) = option_env!("QUANTLOADLY_PROFILE_URL") else {
            return Ok(None);
        };
        let invalid = || {
            QlError::new(
                ErrorCode::ConfigInvalid,
                "Protocol profile update unavailable or invalid",
                false,
            )
        };
        let url = Url::parse(url).map_err(|_| invalid())?;
        if url.scheme() != "https"
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(invalid());
        }
        let mut response = apple_http_builder()
            .timeout(std::time::Duration::from_secs(8))
            .build()
            .map_err(|_| invalid())?
            .get(url)
            .send()
            .await
            .map_err(|_| invalid())?;
        if response.status().as_u16() != 200 {
            return Err(invalid());
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| invalid())? {
            if body.len() + chunk.len() > MAX_PROFILE_BYTES + 64 {
                return Err(invalid());
            }
            body.extend_from_slice(&chunk);
        }
        let active = Self::active()?.profile_version;
        let profile = Self::verify_envelope(&body, active.saturating_sub(1))?;
        Ok((profile.profile_version > active).then_some((profile.profile_version, body)))
    }

    pub fn activate_envelope(bytes: &[u8]) -> Result<Self, QlError> {
        let verified = Self::verify_envelope(bytes, Self::compiled_default()?.profile_version)?;
        let active = verified.clone();
        ACTIVE_PROFILE.set(verified).map_err(|_| {
            QlError::new(
                ErrorCode::ConfigInvalid,
                "Protocol profile already loaded",
                false,
            )
        })?;
        Ok(active)
    }

    pub fn xcode_identity<'a>(&'a self, info: &'a str, agent: &'a str) -> (&'a str, &'a str) {
        let origin = crate::AnisetteOrigin::advertised(info, agent);
        let claim = crate::claim_for(crate::RequestClass::XcodeAppToken, origin);
        if claim.platform == crate::ClaimedPlatform::Mac && origin != crate::AnisetteOrigin::Mac {
            (&self.mac_client_info, &self.mac_user_agent)
        } else {
            (info, agent)
        }
    }

    /// Parses the compiled-in default profile.
    pub fn compiled_default() -> Result<Self, QlError> {
        serde_json::from_str(DEFAULT_PROFILE_JSON).map_err(|e| {
            QlError::new(
                ErrorCode::Internal,
                format!("corrupt compiled-in protocol profile: {e}"),
                false,
            )
        })
    }

    /// Verifies size, Ed25519 signature, schema version, monotonic rollback
    /// protection, dates and header values. Any one of `verifying_keys` may sign,
    /// so a build can trust the next key before the old one is retired.
    pub fn verify_signed_update(
        payload: &[u8],
        signature_bytes: &[u8; 64],
        verifying_keys: &[VerifyingKey],
        current_version: u64,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Result<Self, QlError> {
        if payload.len() > MAX_PROFILE_BYTES {
            return Err(QlError::new(
                ErrorCode::IpcProtocolError,
                format!("protocol profile exceeds {MAX_PROFILE_BYTES} byte limit"),
                false,
            ));
        }

        let sig = Signature::from_bytes(signature_bytes);
        if !verifying_keys
            .iter()
            .any(|key| key.verify_strict(payload, &sig).is_ok())
        {
            return Err(QlError::new(
                ErrorCode::IpcProtocolError,
                "protocol profile Ed25519 signature verification failed",
                false,
            ));
        }

        let parsed: Self = serde_json::from_slice(payload).map_err(|e| {
            QlError::new(
                ErrorCode::IpcProtocolError,
                format!("invalid protocol profile JSON: {e}"),
                false,
            )
        })?;

        if parsed.schema_version != 1 {
            return Err(QlError::new(
                ErrorCode::IpcProtocolError,
                format!(
                    "unsupported protocol profile schema version {}",
                    parsed.schema_version
                ),
                false,
            ));
        }

        if parsed.profile_version <= current_version {
            return Err(QlError::new(
                ErrorCode::IpcProtocolError,
                format!(
                    "rejected protocol profile rollback: {} <= current {}",
                    parsed.profile_version, current_version
                ),
                false,
            ));
        }

        let date = |value: &str| {
            chrono::DateTime::parse_from_rfc3339(value)
                .map(|date| date.with_timezone(&chrono::Utc))
                .map_err(|_| {
                    QlError::new(
                        ErrorCode::ConfigInvalid,
                        "Invalid protocol profile date",
                        false,
                    )
                })
        };
        let published = date(&parsed.published_at)?;
        if let Some(expires) = parsed.expires_at.as_deref().map(date).transpose()? {
            if expires <= published {
                return Err(QlError::new(
                    ErrorCode::ConfigInvalid,
                    "Protocol profile expires before it was published",
                    false,
                ));
            }
            if expires <= now {
                return Err(QlError::new(
                    ErrorCode::ConfigInvalid,
                    format!(
                        "Protocol profile {} expired at {expires}",
                        parsed.profile_version
                    ),
                    false,
                ));
            }
        }

        if parsed.two_factor_order != ["trusted_device_push", "sms"]
            && parsed.two_factor_order != ["sms", "trusted_device_push"]
        {
            return Err(QlError::new(
                ErrorCode::ConfigInvalid,
                "Invalid two-factor order",
                false,
            ));
        }
        for field in [
            &parsed.mac_client_info,
            &parsed.mac_user_agent,
            &parsed.android_client_info,
            &parsed.android_user_agent,
            &parsed.xcode_version,
            &parsed.plist_content_type,
            &parsed.sms_content_type,
        ] {
            if field.trim().is_empty() || reqwest::header::HeaderValue::from_str(field).is_err() {
                return Err(QlError::new(
                    ErrorCode::ConfigInvalid,
                    "Invalid protocol header",
                    false,
                ));
            }
        }
        Ok(parsed)
    }
}

/// Builds the common Apple transport with HTTPS and one request origin.
pub fn apple_http_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .http1_title_case_headers()
        .connect_timeout(std::time::Duration::from_secs(10))
        .timeout(std::time::Duration::from_secs(20))
}

/// Says what went wrong with a connection. The message of the error itself names only the address.
pub(crate) fn connection_error(error: &reqwest::Error) -> String {
    let what = if error.is_timeout() {
        "Apple did not answer in time"
    } else if error.is_connect() {
        "could not connect to Apple"
    } else {
        "the connection ended without an answer from Apple"
    };
    let mut cause: &dyn std::error::Error = error;
    while let Some(source) = cause.source() {
        cause = source;
    }
    // Without a source, the error can only repeat the address.
    if std::ptr::addr_eq(cause, error) {
        return what.to_owned();
    }
    format!("{what} ({cause})")
}

/// Collects at most 4 MiB after any HTTP decompression performed by reqwest.
pub async fn read_response_body(
    mut response: reqwest::Response,
    code: ErrorCode,
) -> Result<Vec<u8>, QlError> {
    const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;
    let too_large = || QlError::new(code, "HTTP response exceeds 4 MiB", false);
    if response
        .content_length()
        .is_some_and(|length| length > MAX_BODY_BYTES as u64)
    {
        return Err(too_large());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|error| {
        QlError::new(
            code,
            format!("Failed to read HTTP response: {}", error.without_url()),
            true,
        )
    })? {
        if chunk.len() > MAX_BODY_BYTES - body.len() {
            return Err(too_large());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

pub async fn read_response_text(
    response: reqwest::Response,
    code: ErrorCode,
) -> Result<String, QlError> {
    let body = read_response_body(response, code).await?;
    Ok(String::from_utf8_lossy(&body).into_owned())
}

/// Exponential backoff with bounded jitter for transient HTTP 503 retries.
pub(crate) fn service_retry_delay(attempt: usize, jitter_ms: u64) -> std::time::Duration {
    std::time::Duration::from_millis(250 * (1 << attempt.min(2)) + jitter_ms.min(100))
}

/// Hardcoded network allow-list (§3.7): Apple auth and Developer Services requests
/// may ONLY go to HTTPS `*.apple.com` or `*.mzstatic.com`.
pub fn validate_apple_url(raw_url: &str) -> Result<Url, QlError> {
    let parsed = Url::parse(raw_url).map_err(|e| {
        QlError::new(
            ErrorCode::IpcProtocolError,
            format!("invalid Apple URL: {e}"),
            false,
        )
    })?;

    if parsed.scheme() != "https"
        || parsed.port().is_some()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err(QlError::new(
            ErrorCode::IpcProtocolError,
            "Apple requests must use HTTPS on the default port without URL credentials",
            false,
        ));
    }

    let Some(host) = parsed.host_str() else {
        return Err(QlError::new(
            ErrorCode::IpcProtocolError,
            "Apple URL missing host",
            false,
        ));
    };

    let host_lower = host.to_ascii_lowercase();
    let allowed = host_lower == "apple.com"
        || host_lower.ends_with(".apple.com")
        || host_lower == "mzstatic.com"
        || host_lower.ends_with(".mzstatic.com");

    if !allowed {
        return Err(QlError::new(
            ErrorCode::IpcProtocolError,
            format!("blocked non-Apple host in allow-list: {host_lower}"),
            false,
        ));
    }

    Ok(parsed)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    #[test]
    fn platform_follows_server_except_for_xcode() {
        let profile = ProtocolProfile::compiled_default().unwrap();
        assert_eq!(
            crate::AnisetteOrigin::advertised("phone", "Android"),
            crate::AnisetteOrigin::Android
        );
        assert_eq!(
            crate::AnisetteOrigin::advertised("Windows NT", "agent"),
            crate::AnisetteOrigin::Windows
        );
        assert_eq!(
            profile.xcode_identity("Android", "agent").0,
            profile.mac_client_info
        );
        assert_eq!(
            profile.xcode_identity("custom Mac", "agent").0,
            "custom Mac"
        );
    }

    #[test]
    fn default_profile_parses() {
        let p = ProtocolProfile::compiled_default().unwrap();
        assert_eq!(p.schema_version, 1);
        assert_eq!(p.profile_version, 3);
        // Apple closes the connection on the longer form that names CFNetwork.
        assert_eq!(p.mac_user_agent, "akd/1.0");
        assert!(p.mac_client_info.contains("<Mac OS X;"));
        assert_eq!(p.plist_content_type, "text/xml");
    }

    #[test]
    fn ed25519_verification_and_rollback_protection_work() {
        let sk = SigningKey::from_bytes(&[7u8; 32]);
        let vk = sk.verifying_key();

        let v2_json = version(DEFAULT_PROFILE_JSON, 2);
        let sig = sk.sign(v2_json.as_bytes());

        let now = chrono::Utc::now();
        let vk = [vk];

        // Valid upgrade 1 -> 2
        let updated =
            ProtocolProfile::verify_signed_update(v2_json.as_bytes(), &sig.to_bytes(), &vk, 1, now)
                .unwrap();
        assert_eq!(updated.profile_version, 2);

        // Rollback 2 -> 2 rejected
        assert!(
            ProtocolProfile::verify_signed_update(v2_json.as_bytes(), &sig.to_bytes(), &vk, 2, now)
                .is_err()
        );

        // Tampered payload rejected
        let tampered = v2_json.replace("text/xml", "text/plain");
        assert!(
            ProtocolProfile::verify_signed_update(
                tampered.as_bytes(),
                &sig.to_bytes(),
                &vk,
                1,
                now
            )
            .is_err()
        );
    }

    fn envelope(key: &SigningKey, json: &str) -> Vec<u8> {
        let mut bytes = key.sign(json.as_bytes()).to_bytes().to_vec();
        bytes.extend_from_slice(json.as_bytes());
        bytes
    }

    fn version(json: &str, version: u64) -> String {
        json.replace(
            "\"profile_version\": 3",
            &format!("\"profile_version\": {version}"),
        )
    }

    #[test]
    fn corrupt_unsigned_and_foreign_envelopes_are_rejected() {
        let key = SigningKey::from_bytes(&[7; 32]);
        let keys = [key.verifying_key()];
        let now = chrono::Utc::now();
        let json = version(DEFAULT_PROFILE_JSON, 2);
        let good = envelope(&key, &json);
        assert!(ProtocolProfile::verify_envelope_with(&good, &keys, 1, now).is_ok());

        let mut flipped = good.clone();
        flipped[70] ^= 1;
        let mut zero_signature = good.clone();
        zero_signature[..64].fill(0);
        let foreign = envelope(&SigningKey::from_bytes(&[9; 32]), &json);
        let not_json = envelope(&key, "not json");
        let unknown_schema = envelope(
            &key,
            &json.replace("\"schema_version\": 1", "\"schema_version\": 2"),
        );
        let bad_header = envelope(&key, &json.replace("text/xml", "text/xml\\r\\nX: y"));
        let bad_order = envelope(&key, &json.replace("\"sms\"]", "\"email\"]"));
        let bad_date = envelope(&key, &json.replace("2027-01-02T00:00:00Z", "yesterday"));
        let mut oversized = json.clone();
        oversized.push_str(&" ".repeat(MAX_PROFILE_BYTES));
        let oversized = envelope(&key, &oversized);
        for (name, bytes) in [
            ("empty", Vec::new()),
            ("signature only", good[..64].to_vec()),
            ("truncated", good[..good.len() - 1].to_vec()),
            ("flipped", flipped),
            ("zero signature", zero_signature),
            ("foreign key", foreign),
            ("not json", not_json),
            ("unknown schema", unknown_schema),
            ("bad header", bad_header),
            ("bad order", bad_order),
            ("bad date", bad_date),
            ("oversized", oversized),
        ] {
            assert!(
                ProtocolProfile::verify_envelope_with(&bytes, &keys, 1, now).is_err(),
                "{name} was accepted"
            );
        }
    }

    #[test]
    fn a_build_can_trust_the_next_key_during_rotation() {
        let old = SigningKey::from_bytes(&[1; 32]);
        let next = SigningKey::from_bytes(&[2; 32]);
        let pinned = format!(
            "{}, {}",
            hex::encode(old.verifying_key().as_bytes()),
            hex::encode(next.verifying_key().as_bytes())
        );
        let keys = parse_pinned_keys(&pinned).unwrap();
        let now = chrono::Utc::now();
        for (signer, version_number) in [(&old, 2), (&next, 3)] {
            let bytes = envelope(signer, &version(DEFAULT_PROFILE_JSON, version_number));
            let profile = ProtocolProfile::verify_envelope_with(&bytes, &keys, 1, now).unwrap();
            assert_eq!(profile.profile_version, version_number);
        }
        // After the old key is retired, its envelopes no longer verify.
        let retired = parse_pinned_keys(&hex::encode(next.verifying_key().as_bytes())).unwrap();
        let bytes = envelope(&old, &version(DEFAULT_PROFILE_JSON, 4));
        assert!(ProtocolProfile::verify_envelope_with(&bytes, &retired, 1, now).is_err());

        for raw in ["", "zz", "00", &[pinned.as_str(); 3].join(",")] {
            assert!(parse_pinned_keys(raw).is_err(), "{raw}");
        }
    }

    #[test]
    fn expired_profiles_are_rejected() {
        let key = SigningKey::from_bytes(&[7; 32]);
        let keys = [key.verifying_key()];
        let json = version(DEFAULT_PROFILE_JSON, 2).replace(
            "\"two_factor_order\"",
            "\"expires_at\": \"2027-02-01T00:00:00Z\",\n  \"two_factor_order\"",
        );
        let bytes = envelope(&key, &json);
        let before = chrono::DateTime::parse_from_rfc3339("2027-01-31T23:59:59Z")
            .unwrap()
            .to_utc();
        let after = chrono::DateTime::parse_from_rfc3339("2027-02-01T00:00:00Z")
            .unwrap()
            .to_utc();
        let profile = ProtocolProfile::verify_envelope_with(&bytes, &keys, 1, before).unwrap();
        assert_eq!(profile.expires_at.as_deref(), Some("2027-02-01T00:00:00Z"));
        let err = ProtocolProfile::verify_envelope_with(&bytes, &keys, 1, after).unwrap_err();
        assert!(err.message.contains("expired"), "{}", err.message);

        let backwards = envelope(&key, &json.replace("2027-02-01", "2026-02-01"));
        assert!(ProtocolProfile::verify_envelope_with(&backwards, &keys, 1, before).is_err());
    }

    #[test]
    fn apple_url_allowlist_blocks_non_apple_and_http() {
        assert!(validate_apple_url("https://gsa.apple.com/grandslam/GsService2").is_ok());
        assert!(
            validate_apple_url(
                "https://developerservices2.apple.com/services/QH65B2/listTeams.action"
            )
            .is_ok()
        );
        assert!(validate_apple_url("http://gsa.apple.com/grandslam/GsService2").is_err());
        assert!(validate_apple_url("https://apple.com.evil.example/steal").is_err());
        assert!(validate_apple_url("https://notapple.com/").is_err());
        assert!(validate_apple_url("https://gsa.apple.com:8443/").is_err());
        assert!(validate_apple_url("https://user:pass@gsa.apple.com/").is_err());
        assert!(validate_apple_url("https://gsa.apple.com:443/").is_ok());
    }
    #[tokio::test]
    async fn apple_transport_does_not_follow_redirects() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let https_only = apple_http_builder().no_proxy().build().unwrap();
        let error = https_only
            .get(format!("http://{addr}/"))
            .send()
            .await
            .unwrap_err();
        assert!(error.is_builder());
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(20), listener.accept())
                .await
                .is_err()
        );

        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0; 2048];
            assert!(socket.read(&mut request).await.unwrap() > 0);
            let response = format!(
                "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://{addr}/next\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        });
        // Use plaintext only in this loopback fixture to isolate the redirect policy.
        let client = apple_http_builder()
            .https_only(false)
            .no_proxy()
            .build()
            .unwrap();
        let response = client.get(format!("http://{addr}/")).send().await.unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::TEMPORARY_REDIRECT);
        server.await.unwrap();
    }
    #[tokio::test]
    async fn response_reader_rejects_content_larger_than_its_budget() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0; 2048];
            assert!(socket.read(&mut request).await.unwrap() > 0);
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4194305\r\n\r\n")
                .await
                .unwrap();
        });
        let client = apple_http_builder()
            .https_only(false)
            .no_proxy()
            .build()
            .unwrap();
        let response = client.get(format!("http://{addr}/")).send().await.unwrap();
        let error = read_response_body(response, ErrorCode::AppleGrandSlamUnavailable)
            .await
            .unwrap_err();
        assert!(!error.retryable);
        server.await.unwrap();
    }
}
