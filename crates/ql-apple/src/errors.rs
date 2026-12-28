//! Apple error code taxonomy (§10) with strict non-retry guards to prevent account lockouts (§3.5).

use ql_types::{ErrorCode, QlError};

/// Apple refused the machine identity ("possible environment mismatch").
const IDENTITY_REJECTED: i64 = -29004;

/// Marks a refused machine identity as worth replacing. Only the first login request may use
/// this: Apple answers it before it sees any proof of the password, so another attempt cannot
/// count as a failed password.
pub(crate) fn identity_may_be_replaced(error: QlError) -> QlError {
    let retryable = error.retryable || is_identity_rejection(&error);
    QlError { retryable, ..error }
}

/// Whether Apple refused the machine identity rather than the account.
#[must_use]
pub fn is_identity_rejection(error: &QlError) -> bool {
    error.code == ErrorCode::AppleClientInfoMismatch && error.raw_code.as_deref() == Some("-29004")
}

/// Maps an Apple GrandSlam / Developer Services numeric error code to a stable `QlError`.
///
/// Apple does not document these numbers. The App ID ones follow AltSign, an open-source
/// client of the same service.
#[must_use]
pub fn map_apple_error(ec: i64, em: &str) -> QlError {
    let (code, retryable) = match ec {
        -80045 | IDENTITY_REJECTED => (ErrorCode::AppleClientInfoMismatch, false),
        -80046 => (ErrorCode::AppleTokenPlatformRejected, false),
        -20101 | -20970 | -22406 => (ErrorCode::AppleInvalidCredentials, false),
        -22411 => (ErrorCode::AppleTwoFactorFailed, false),
        -20209 => (ErrorCode::AppleAccountLocked, false),
        -80009 | -45061 | -22421 => (ErrorCode::EnvAnisetteUnavailable, true),
        -21669 => (ErrorCode::AppleTwoFactorFailed, false),
        1100 => (ErrorCode::AppleSessionExpired, false),
        7460 => (ErrorCode::AppleDevelopmentCertificateUnavailable, false),
        9120 | 9400 => (ErrorCode::AppleAppIdLimitReached, false),
        9401 | 9412 => (ErrorCode::AppleBundleIdUnavailable, false),
        _ => (ErrorCode::AppleGrandSlamUnavailable, false),
    };
    let code = app_id_refusal(em).unwrap_or(code);
    QlError::new(code, em, retryable).with_raw_code(ec.to_string())
}

/// Recognizes the two App ID refusals that need a different answer from the user by Apple's
/// own wording, which outranks an undocumented number. Requests ask for English replies.
fn app_id_refusal(em: &str) -> Option<ErrorCode> {
    let text = em.to_ascii_lowercase();
    if text.contains("maximum app id limit") {
        Some(ErrorCode::AppleAppIdLimitReached)
    } else if text.contains("app id with identifier") && text.contains("not available") {
        Some(ErrorCode::AppleBundleIdUnavailable)
    } else {
        None
    }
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
        for ec in [
            -29004, -20970, -80045, -80046, -20101, -22406, -22411, -20209, 7460, 9120, 9401, 9412,
        ] {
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

    #[test]
    fn only_a_refused_identity_becomes_replaceable() {
        let refused = map_apple_error(-29004, "possible environment mismatch");
        assert_eq!(refused.code, ErrorCode::AppleClientInfoMismatch);
        assert!(is_identity_rejection(&refused));
        assert!(identity_may_be_replaced(refused).retryable);
        for ec in [-20970, -22406, -20209, -80045] {
            let error = map_apple_error(ec, "apple error");
            assert!(!is_identity_rejection(&error), "{ec}");
            assert!(!identity_may_be_replaced(error).retryable, "{ec}");
        }
    }

    #[test]
    fn app_id_and_password_refusals_are_told_apart() {
        for (ec, expected) in [
            (-22406, ErrorCode::AppleInvalidCredentials),
            (-20970, ErrorCode::AppleInvalidCredentials),
            (1100, ErrorCode::AppleSessionExpired),
            (9120, ErrorCode::AppleAppIdLimitReached),
            (9401, ErrorCode::AppleBundleIdUnavailable),
            (9412, ErrorCode::AppleBundleIdUnavailable),
            (35, ErrorCode::AppleGrandSlamUnavailable),
        ] {
            assert_eq!(map_apple_error(ec, "apple error").code, expected, "{ec}");
        }
        let limit = "Your maximum App ID limit has been reached. You may create up to 10 App IDs every 7 days.";
        let taken = "An App ID with Identifier 'com.example.app' is not available. Please enter a different string.";
        for ec in [9120, 9401, 1] {
            let error = map_apple_error(ec, limit);
            assert_eq!(error.code, ErrorCode::AppleAppIdLimitReached, "{ec}");
            assert_eq!(error.message, limit);
            assert_eq!(error.raw_code, Some(ec.to_string()));
            assert_eq!(
                map_apple_error(ec, taken).code,
                ErrorCode::AppleBundleIdUnavailable,
                "{ec}"
            );
        }
    }
}
