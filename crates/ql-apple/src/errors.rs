//! Apple error code taxonomy (§10) with strict non-retry guards to prevent account lockouts (§3.5).

use ql_types::{ErrorCode, QlError};

/// Maps an Apple GrandSlam / Developer Services numeric error code to a stable `QlError`.
#[must_use]
pub fn map_apple_error(ec: i64, em: &str) -> QlError {
    let (code, retryable) = match ec {
        -80045 => (ErrorCode::AppleClientInfoMismatch, false),
        -80046 => (ErrorCode::AppleTokenPlatformRejected, false),
        -20101 => (ErrorCode::AppleInvalidCredentials, false),
        -22411 => (ErrorCode::AppleTwoFactorFailed, false),
        -20209 => (ErrorCode::AppleAccountLocked, false),
        -80009 | -45061 | -22421 => (ErrorCode::EnvAnisetteUnavailable, true),
        -21669 => (ErrorCode::AppleTwoFactorFailed, false),
        1100 | -22406 => (ErrorCode::AppleSessionExpired, false),
        7460 => (ErrorCode::AppleDevelopmentCertificateUnavailable, false),
        9400 | 9401 => (ErrorCode::AppleAppIdLimitReached, false),
        _ => (ErrorCode::AppleGrandSlamUnavailable, false),
    };
    QlError::new(code, em, retryable).with_raw_code(ec.to_string())
}

/// Whether an HTTP status from Apple describes a passing condition: rate limiting or a server fault.
pub(crate) fn is_transient_http_status(status: u16) -> bool {
    status == 429 || (500..600).contains(&status)
}

/// Maps HTTP-level Apple responses (e.g., `503` vs edge HTML `403`).
#[must_use]
pub fn map_apple_http_error(status: u16, is_html: bool) -> QlError {
    if status == 503 {
        return QlError::new(
            ErrorCode::AppleGrandSlamUnavailable,
            "Apple GrandSlam returned HTTP 503 (transient; retry on fresh connection)",
            true,
        )
        .with_raw_code("HTTP_503");
    }
    if status == 403 && is_html {
        return QlError::new(
            ErrorCode::AppleEdgeRejected,
            "Apple edge rejected the request with HTML 403; update protocol-profile",
            false,
        )
        .with_raw_code("HTTP_403_HTML");
    }
    QlError::new(
        ErrorCode::AppleGrandSlamUnavailable,
        format!("Apple server returned HTTP {status}"),
        is_transient_http_status(status),
    )
    .with_raw_code(format!("HTTP_{status}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lockout_sensitive_errors_are_never_retryable() {
        for ec in [-80045, -80046, -20101, -22411, -20209, 7460, 9401] {
            let err = map_apple_error(ec, "apple error");
            assert!(!err.retryable, "error {ec} must never auto-retry");
        }
        for status in [429, 500, 502, 503, 504] {
            assert!(map_apple_http_error(status, false).retryable, "{status}");
        }
        for status in [400, 401, 403, 404] {
            assert!(!map_apple_http_error(status, false).retryable, "{status}");
        }
        assert!(!map_apple_http_error(403, true).retryable);
        assert_eq!(
            map_apple_http_error(403, true).code,
            ErrorCode::AppleEdgeRejected
        );
    }
}
