//! Ed25519-signed, rollback-protected, domain-allowlisted Apple `protocol-profile`.

use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use ql_types::{ErrorCode, QlError};
use serde::{Deserialize, Serialize};
use url::Url;

/// Maximum permitted size of a downloaded protocol profile (64 KiB).
pub const MAX_PROFILE_BYTES: usize = 64 * 1024;

/// Compiled-in default protocol profile (v1, verified in M0 Spike 3 on 2026-11-29).
pub const DEFAULT_PROFILE_JSON: &str = r#"{
  "schema_version": 1,
  "profile_version": 1,
  "published_at": "2026-11-29T00:00:00Z",
  "mac_client_info": "<MacBookPro13,3> <Mac OS X;10.12.6;16G29> <com.apple.AuthKit/1 (com.apple.akd/1.0)>",
  "mac_user_agent": "akd/1.0 CFNetwork/811.5.4 Darwin/16.7.0",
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
}

impl ProtocolProfile {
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

    /// Verifies size, Ed25519 signature, schema version, and monotonic rollback protection.
    pub fn verify_signed_update(
        payload: &[u8],
        signature_bytes: &[u8; 64],
        verifying_key: &VerifyingKey,
        current_version: u64,
    ) -> Result<Self, QlError> {
        if payload.len() > MAX_PROFILE_BYTES {
            return Err(QlError::new(
                ErrorCode::IpcProtocolError,
                format!("protocol profile exceeds {MAX_PROFILE_BYTES} byte limit"),
                false,
            ));
        }

        let sig = Signature::from_bytes(signature_bytes);
        verifying_key.verify(payload, &sig).map_err(|_| {
            QlError::new(
                ErrorCode::IpcProtocolError,
                "protocol profile Ed25519 signature verification failed",
                false,
            )
        })?;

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
    fn default_profile_parses() {
        let p = ProtocolProfile::compiled_default().unwrap();
        assert_eq!(p.schema_version, 1);
        assert_eq!(p.profile_version, 1);
        assert_eq!(p.plist_content_type, "text/xml");
    }

    #[test]
    fn ed25519_verification_and_rollback_protection_work() {
        let sk = SigningKey::from_bytes(&[7u8; 32]);
        let vk = sk.verifying_key();

        let v2_json =
            DEFAULT_PROFILE_JSON.replace("\"profile_version\": 1", "\"profile_version\": 2");
        let sig = sk.sign(v2_json.as_bytes());

        // Valid upgrade 1 -> 2
        let updated =
            ProtocolProfile::verify_signed_update(v2_json.as_bytes(), &sig.to_bytes(), &vk, 1)
                .unwrap();
        assert_eq!(updated.profile_version, 2);

        // Rollback 2 -> 2 rejected
        assert!(
            ProtocolProfile::verify_signed_update(v2_json.as_bytes(), &sig.to_bytes(), &vk, 2)
                .is_err()
        );

        // Tampered payload rejected
        let tampered = v2_json.replace("text/xml", "text/plain");
        assert!(
            ProtocolProfile::verify_signed_update(tampered.as_bytes(), &sig.to_bytes(), &vk, 1)
                .is_err()
        );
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
