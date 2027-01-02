//! Apple error code taxonomy (§10) with strict non-retry guards to prevent account lockouts (§3.5).

use ql_types::{ErrorCode, QlError};

/// Apple refused the machine identity ("possible environment mismatch").
const IDENTITY_REJECTED: i64 = -29004;

/// Apple no longer takes the machine identity. Other clients report that only a new one helps.
const IDENTITY_STALE: i64 = -22410;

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
    error.code == ErrorCode::AppleClientInfoMismatch
        && matches!(error.raw_code.as_deref(), Some("-29004" | "-22410"))
}

/// Explains `-20970` in answer to the first login request. Apple has not seen any proof of the
/// password then, and gives the same answer when it turns the client away, so the password must
/// not be called wrong.
pub(crate) fn refused_before_password(error: QlError) -> QlError {
    if error.code != ErrorCode::AppleInvalidCredentials
        || error.raw_code.as_deref() != Some("-20970")
    {
        return error;
    }
    QlError {
        message: format!(
            "Apple refused the sign-in before checking the password. Check the Apple ID at account.apple.com. If it works there, Apple may be refusing this version of Quantloadly: do not repeat the sign-in. ({})",
            error.message
        ),
        ..error
    }
}

/// Marks an error that came after Apple checked the password. Some of Apple's codes blame the
/// Anisette data, and trying them on another server would check the password again.
#[must_use]
pub fn after_password(error: QlError) -> QlError {
    if error.code != ErrorCode::EnvAnisetteUnavailable {
        return error;
    }
    QlError {
        code: ErrorCode::AppleGrandSlamUnavailable,
        retryable: false,
        ..error
    }
}

const VERIFICATION_REFUSED: &str = "HTTP-401";

/// Apple accepted the password, but not the request for a verification code that followed.
pub(crate) fn verification_refused(answer: &str) -> QlError {
    QlError::new(
        ErrorCode::AppleEdgeRejected,
        format!("Apple did not accept the request for a verification code ({answer}). Wait before you try again: frequent attempts can make Apple refuse for longer."),
        false,
    )
    .with_raw_code(VERIFICATION_REFUSED)
}

/// Whether Apple turned a new sign-in away at the verification step without giving a reason.
#[must_use]
pub fn is_verification_refusal(error: &QlError) -> bool {
    error.code == ErrorCode::AppleEdgeRejected
        && error.raw_code.as_deref() == Some(VERIFICATION_REFUSED)
}

const CODES_LOCKED: &str = "CODES_LOCKED";

/// Apple takes no more verification codes for the account for now.
pub(crate) fn codes_locked() -> QlError {
    QlError::new(
        ErrorCode::AppleTwoFactorFailed,
        "Apple has paused verification codes for this account after too many tries.",
        false,
    )
    .with_raw_code(CODES_LOCKED)
}

/// Whether Apple asks to stop: too many requests or too many codes.
#[must_use]
pub fn is_rate_limit(error: &QlError) -> bool {
    matches!(
        error.raw_code.as_deref(),
        Some("HTTP_429" | "-22411" | CODES_LOCKED)
    )
}

/// Whether Apple says that the account is locked. It uses these words with `-20209` and has been
/// seen to use them with `-20970`, the number of wrong account details.
fn says_locked(em: &str) -> bool {
    em.to_ascii_lowercase().contains("has been locked")
}

/// A locked account reported by one of the verification requests.
pub(crate) fn locked_account(code: &str, message: &str) -> Option<QlError> {
    (code == "-20209" || says_locked(message)).then(|| {
        QlError::new(ErrorCode::AppleAccountLocked, message, false).with_raw_code("-20209")
    })
}

/// Maps an Apple GrandSlam / Developer Services numeric error code to a stable `QlError`.
///
/// Apple does not document these numbers. The App ID ones follow AltSign, an open-source
/// client of the same service.
#[must_use]
pub fn map_apple_error(ec: i64, em: &str) -> QlError {
    let (code, retryable) = match ec {
        -80045 | IDENTITY_REJECTED | IDENTITY_STALE => (ErrorCode::AppleClientInfoMismatch, false),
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
    let code = if says_locked(em) {
        ErrorCode::AppleAccountLocked
    } else {
        app_id_refusal(em).unwrap_or(code)
    };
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
#[allow(clippy::unwrap_used)]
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
    fn a_locked_account_is_recognized_whatever_the_number() {
        let text = "This Apple Account has been locked for security reasons. Visit iForgot.";
        for ec in [-20209, -20970, -22406] {
            let error = refused_before_password(map_apple_error(ec, text));
            assert_eq!(error.code, ErrorCode::AppleAccountLocked, "{ec}");
            assert_eq!(error.message, text);
        }
        assert_eq!(
            locked_account("-28248", text).unwrap().code,
            ErrorCode::AppleAccountLocked
        );
        assert!(locked_account("-20209", "").is_some());
        assert!(locked_account("-21669", "Incorrect verification code.").is_none());
    }

    #[test]
    fn a_stale_identity_is_replaceable_like_a_refused_one() {
        let stale = map_apple_error(-22410, "This action could not be completed. Try again.");
        assert!(!stale.retryable);
        assert!(is_identity_rejection(&stale));
        assert!(identity_may_be_replaced(stale).retryable);
    }

    #[test]
    fn a_refusal_before_the_password_does_not_blame_it() {
        let error = refused_before_password(map_apple_error(-20970, "entered incorrectly"));
        assert_eq!(error.code, ErrorCode::AppleInvalidCredentials);
        assert_eq!(error.raw_code.as_deref(), Some("-20970"));
        assert!(error.message.contains("before checking the password"));
        assert!(error.message.contains("entered incorrectly"));
        for ec in [-22406, -20209, -29004] {
            let error = map_apple_error(ec, "apple error");
            assert_eq!(refused_before_password(error.clone()), error);
        }
    }

    #[test]
    fn an_anisette_error_after_the_password_does_not_start_another_attempt() {
        for ec in [-80009, -45061, -22421] {
            let error = map_apple_error(ec, "apple error");
            assert_eq!(error.code, ErrorCode::EnvAnisetteUnavailable);
            let error = after_password(error);
            assert_eq!(error.code, ErrorCode::AppleGrandSlamUnavailable);
            assert!(!error.retryable);
        }
        let locked = map_apple_error(-20209, "locked");
        assert_eq!(after_password(locked.clone()), locked);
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
