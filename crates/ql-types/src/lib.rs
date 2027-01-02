//! Shared domain models, branding configuration, error taxonomy, and redaction helpers.

use serde::{Deserialize, Serialize};
use thiserror::Error;
use zeroize::Zeroize;

/// Current version of the JSON-RPC 2.0 IPC protocol.
pub const PROTOCOL_VERSION: u32 = 1;

/// Maximum safe Unix domain socket path length on macOS (`sockaddr_un.sun_path`).
pub const MAX_UNIX_SOCKET_PATH_BYTES: usize = 104;

/// Centralized branding configuration so display name, Bundle ID, and URL scheme
/// can be changed in one place.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrandConfig {
    pub display_name: &'static str,
    pub bundle_id: &'static str,
    pub launch_agent_label: &'static str,
    pub url_scheme: &'static str,
}

impl Default for BrandConfig {
    fn default() -> Self {
        Self {
            display_name: "Quantloadly",
            bundle_id: "com.quantloadly.app",
            launch_agent_label: "com.quantloadly.app.agent",
            url_scheme: "quantloadly",
        }
    }
}

/// Stable error codes mapped across Rust core, IPC, and SwiftUI localization.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    // Apple authentication & Developer Services
    AppleClientInfoMismatch,
    AppleTokenPlatformRejected,
    AppleInvalidCredentials,
    AppleSessionExpired,
    AppleGrandSlamUnavailable,
    AppleEdgeRejected,
    AppleAppIdLimitReached,
    AppleBundleIdUnavailable,
    AppleActiveAppLimitReached,
    AppleAccountLocked,
    AppleSignInPaused,
    AppleTwoFactorFailed,
    AppleSmsUnavailable,
    AppleDevelopmentCertificateUnavailable,
    AppleTeamSelectionRequired,
    AppleSigningIdentityChanged,
    RemoteAnisetteConsentRequired,
    ManagedAppChanged,
    DeviceBusy,
    // Device
    DeviceUntrusted,
    DeviceLocked,
    DeviceDeveloperModeDisabled,
    DeviceInstallProhibited,
    DeviceUnsupportedArchitecture,
    DeviceInsufficientStorage,
    DeviceWifiAsleep,
    DeviceInstallFailed,
    DeviceTransportError,
    // IPA
    IpaEncryptedBinary,
    IpaCorruptArchive,
    IpaInvalidPlist,
    IpaUnsupportedBundle,
    IpaPathTraversalBlocked,
    // Signing material
    SigningCertificateInvalid,
    SigningProfileInvalid,
    // Environment & IPC
    EnvClockSkew,
    EnvOffline,
    EnvAnisetteUnavailable,
    EnvKeychainLocked,
    VaultUnreadable,
    IpcUnauthorizedPeer,
    IpcSocketPathTooLong,
    IpcProtocolError,
    ConfigInvalid,
    JobNotFound,
    JobCancelled,
    Internal,
}

/// Structured error payload returned over IPC and rendered in the UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Error)]
#[error("{code:?}: {message}")]
pub struct QlError {
    pub code: ErrorCode,
    pub raw_code: Option<String>,
    pub message: String,
    pub retryable: bool,
}

impl QlError {
    #[must_use]
    pub fn new(code: ErrorCode, message: impl Into<String>, retryable: bool) -> Self {
        Self {
            code,
            raw_code: None,
            message: message.into(),
            retryable,
        }
    }

    #[must_use]
    pub fn with_raw_code(mut self, raw: impl Into<String>) -> Self {
        self.raw_code = Some(raw.into());
        self
    }
}

/// A secret string wrapper that zeroizes its memory on drop and never prints its contents.
#[derive(Clone, Zeroize)]
#[zeroize(drop)]
pub struct SecretString(String);

impl SecretString {
    #[must_use]
    pub fn new(value: String) -> Self {
        Self(value)
    }

    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for SecretString {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecretString(<redacted>)")
    }
}

/// Masks sensitive tokens, emails, and UDIDs for privacy mode and file logs.
#[must_use]
pub fn redact_identifier(input: &str) -> String {
    if input.contains('@') {
        let mut parts = input.splitn(2, '@');
        let user = parts.next().unwrap_or("");
        let domain = parts.next().unwrap_or("");
        if user.chars().count() <= 2 {
            return format!("***@{domain}");
        }
        let prefix: String = user.chars().take(2).collect();
        return format!("{prefix}***@{domain}");
    }
    if input.chars().count() <= 8 {
        return "<redacted>".to_owned();
    }
    let prefix: String = input.chars().take(4).collect();
    let suffix: String = input
        .chars()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("{prefix}...{suffix}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_string_debug_is_redacted() {
        let s = SecretString::new("super-secret-password".to_owned());
        let rendered = format!("{s:?}");
        assert!(!rendered.contains("super-secret"));
        assert!(rendered.contains("redacted"));
    }

    #[test]
    fn redact_identifier_masks_email_and_udid() {
        assert_eq!(redact_identifier("alice@example.com"), "al***@example.com");
        assert_eq!(redact_identifier("ab@example.com"), "***@example.com");
        assert_eq!(redact_identifier("a@example.com"), "***@example.com");
        assert_eq!(
            redact_identifier("00008130-001234567890001E"),
            "0000...001E"
        );
        assert_eq!(redact_identifier("short"), "<redacted>");
        assert_eq!(redact_identifier("юзер"), "<redacted>");
        assert_eq!(redact_identifier("имя12345"), "<redacted>");
    }

    #[test]
    fn brand_config_defaults_are_consistent() {
        let cfg = BrandConfig::default();
        assert_eq!(cfg.display_name, "Quantloadly");
        assert_eq!(cfg.url_scheme, "quantloadly");
    }
}
