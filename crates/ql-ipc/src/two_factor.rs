use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use ql_apple::gsa::PendingTwoFactor;
use ql_types::{ErrorCode, QlError};
use tokio::sync::Mutex;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

const LIFETIME: Duration = Duration::from_secs(300);
const MAX_CHALLENGES: usize = 8;
const MAX_OPERATIONS: usize = 5;
/// Apple refuses further codes for a while when they are requested too often.
const SMS_INTERVAL: Duration = Duration::from_secs(60);

type ChallengeMap = Mutex<HashMap<String, Challenge>>;

#[derive(Default)]
pub(super) struct Challenges(Arc<ChallengeMap>);

struct Challenge {
    pending: PendingTwoFactor,
    cancelled: CancellationToken,
    remaining: usize,
    sms_sent: Option<Instant>,
    busy: bool,
}

impl Drop for Challenge {
    fn drop(&mut self) {
        self.cancelled.cancel();
    }
}

impl Challenges {
    pub(super) async fn is_empty(&self) -> bool {
        self.0.lock().await.is_empty()
    }

    pub(super) async fn add(&self, id: String, pending: PendingTwoFactor) -> bool {
        let mut entries = self.0.lock().await;
        entries.retain(|_, entry| {
            !entry
                .pending
                .apple_id
                .eq_ignore_ascii_case(&pending.apple_id)
        });
        if entries.len() >= MAX_CHALLENGES {
            return false;
        }
        let cancelled = CancellationToken::new();
        entries.insert(
            id.clone(),
            Challenge {
                sms_sent: sent_sms(&pending).then(Instant::now),
                pending,
                cancelled: cancelled.clone(),
                remaining: MAX_OPERATIONS,
                busy: false,
            },
        );
        let weak = Arc::downgrade(&self.0);
        tokio::spawn(async move {
            tokio::select! {
                () = cancelled.cancelled() => {}
                () = tokio::time::sleep(LIFETIME) => {
                    if let Some(entries) = weak.upgrade() {
                        entries.lock().await.remove(&id);
                    }
                }
            }
        });
        true
    }

    pub(super) async fn start(&self, id: &str) -> Option<(PendingTwoFactor, CancellationToken)> {
        let mut entries = self.0.lock().await;
        let entry = entries.get_mut(id)?;
        if entry.busy || entry.remaining == 0 {
            return None;
        }
        entry.remaining -= 1;
        entry.busy = true;
        Some((entry.pending.clone(), entry.cancelled.clone()))
    }

    pub(super) async fn finish(&self, id: &str, updated: Option<PendingTwoFactor>) {
        let mut entries = self.0.lock().await;
        let Some(entry) = entries.get_mut(id) else {
            return;
        };
        if entry.remaining == 0 {
            entries.remove(id);
            return;
        }
        entry.busy = false;
        if let Some(updated) = updated {
            entry.pending = updated;
        }
    }

    /// Time until another SMS may be requested, if the last one is too recent.
    pub(super) async fn sms_wait(&self, id: &str) -> Option<Duration> {
        let entries = self.0.lock().await;
        let sent = entries.get(id)?.sms_sent?;
        SMS_INTERVAL
            .checked_sub(sent.elapsed())
            .filter(|wait| !wait.is_zero())
    }

    /// Ends an SMS request that Apple answered.
    pub(super) async fn finish_sms(&self, id: &str, updated: PendingTwoFactor) {
        if sent_sms(&updated)
            && let Some(entry) = self.0.lock().await.get_mut(id)
        {
            entry.sms_sent = Some(Instant::now());
        }
        self.finish(id, Some(updated)).await;
    }

    pub(super) async fn cancel(&self, id: &str) {
        self.0.lock().await.remove(id);
    }

    pub(super) async fn remove_account(&self, account: &str) {
        self.0
            .lock()
            .await
            .retain(|_, entry| !entry.pending.apple_id.eq_ignore_ascii_case(account));
    }
}

fn sent_sms(pending: &PendingTwoFactor) -> bool {
    pending.method == ql_apple::gsa::TwoFactorMethod::Sms
        && pending.selected_phone_id.is_some()
        && pending.sms_error.is_none()
}

/// The state of an open challenge for the app. It never contains account secrets.
pub(super) fn response(session_id: &str, pending: &PendingTwoFactor) -> serde_json::Value {
    serde_json::json!({
        "status": "needs_2fa",
        "session_id": session_id,
        "method": pending.method,
        "trusted_phones": pending.trusted_phones,
        "selected_phone_id": pending.selected_phone_id,
        "selected_phone_mode": pending.selected_phone_mode,
        "sms_error": pending.sms_error,
    })
}

pub(super) fn expired() -> QlError {
    QlError::new(
        ErrorCode::AppleSessionExpired,
        "2FA session expired or cancelled; please sign in again",
        false,
    )
}

pub(super) fn sms_too_soon(wait: Duration) -> QlError {
    QlError::new(
        ErrorCode::AppleSmsUnavailable,
        format!(
            "A code was requested less than a minute ago. Wait {} s before you request another.",
            wait.as_secs().max(1)
        ),
        false,
    )
}

/// Whether the challenge ends with this error, because nothing more may be sent for it.
pub(super) fn ends_challenge(error: &QlError) -> bool {
    matches!(
        error.code,
        ErrorCode::AppleSessionExpired
            | ErrorCode::AppleSignInPaused
            | ErrorCode::AppleAccountLocked
            | ErrorCode::AppleInvalidCredentials
    ) || ql_apple::errors::is_verification_refusal(error)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn fixture() -> PendingTwoFactor {
        PendingTwoFactor {
            apple_id: "fixture@example.invalid".to_owned(),
            password: ql_types::SecretString::new("test fixture".to_owned()),
            adsid: String::new(),
            gs_idms_token: String::new(),
            client_info: String::new(),
            user_agent: String::new(),
            url_bag: Default::default(),
            anisette_binding: None,
            method: ql_apple::gsa::TwoFactorMethod::Sms,
            trusted_phones: Vec::new(),
            selected_phone_id: None,
            selected_phone_mode: "sms".to_owned(),
            scnt: None,
            apple_session_id: None,
            sms_error: None,
            sms_required: false,
            code_pushed: false,
        }
    }

    #[test]
    fn the_app_learns_why_an_sms_was_not_sent() {
        let mut pending = fixture();
        assert!(response("fixture", &pending)["sms_error"].is_null());
        pending.method = ql_apple::gsa::TwoFactorMethod::TrustedDevice;
        pending.sms_error = Some(QlError::new(
            ErrorCode::AppleSmsUnavailable,
            "Try again later. (code -28248)",
            false,
        ));
        let response = response("fixture", &pending);
        assert_eq!(response["status"], "needs_2fa");
        assert_eq!(response["method"], "trusted_device");
        assert_eq!(response["sms_error"]["code"], "APPLE_SMS_UNAVAILABLE");
        assert_eq!(
            response["sms_error"]["message"],
            "Try again later. (code -28248)"
        );
        assert!(!response.to_string().contains("test fixture"));
    }

    proptest! {
        #[test]
        fn challenge_operations_obey_busy_budget_and_cancellation(
            attempts in proptest::collection::vec(1usize..8, 0..11),
            cancel_at in proptest::option::of(0usize..9),
        ) {
            tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap().block_on(async {
                let registry = Challenges::default();
                prop_assert!(registry.add("fixture".to_owned(), fixture()).await);
                let mut remaining = MAX_OPERATIONS;
                for (i, busy_attempts) in attempts.into_iter().enumerate() {
                    let started = registry.start("fixture").await;
                    prop_assert_eq!(started.is_some(), remaining > 0);
                    let Some((pending, cancellation)) = started else {
                        continue;
                    };
                    for _ in 0..busy_attempts {
                        prop_assert!(registry.start("fixture").await.is_none());
                    }
                    remaining -= 1;
                    if cancel_at == Some(i) {
                        registry.cancel("fixture").await;
                        remaining = 0;
                    }
                    registry.finish("fixture", Some(pending)).await;
                    prop_assert_eq!(cancellation.is_cancelled(), remaining == 0);
                }
                prop_assert_eq!(registry.0.lock().await.is_empty(), remaining == 0);
                Ok(())
            })?;
        }
    }

    #[tokio::test]
    async fn a_pending_sms_challenge_keeps_a_disconnected_server_alive() {
        let store = Arc::new(ql_store::StateStore::open_in_memory().unwrap());
        let server = super::super::ServerState::new("test", "fixture".to_owned(), store);
        assert!(server.is_idle().await);

        assert!(server.pending_2fa.add("sms".to_owned(), fixture()).await);
        assert!(!server.is_idle().await);

        server.pending_2fa.cancel("sms").await;
        assert!(server.is_idle().await);
    }

    #[tokio::test]
    async fn cancellation_stops_active_challenge_and_prevents_resurrection() {
        let registry = Challenges::default();
        assert!(registry.add("id".to_owned(), fixture()).await);
        let (pending, token) = registry.start("id").await.unwrap();
        assert!(registry.start("id").await.is_none());
        registry.cancel("id").await;
        assert!(token.is_cancelled());
        registry.finish("id", Some(pending)).await;
        assert!(registry.start("id").await.is_none());
    }

    #[tokio::test]
    async fn another_sms_waits_a_minute_after_one_that_apple_sent() {
        let registry = Challenges::default();
        assert!(registry.add("id".to_owned(), fixture()).await);
        assert_eq!(registry.sms_wait("id").await, None);

        let mut refused = fixture();
        refused.selected_phone_id = Some(1);
        refused.sms_error = Some(sms_too_soon(SMS_INTERVAL));
        registry.finish_sms("id", refused.clone()).await;
        assert_eq!(registry.sms_wait("id").await, None);

        refused.sms_error = None;
        registry.finish_sms("id", refused).await;
        let wait = registry.sms_wait("id").await.unwrap();
        assert!(wait <= SMS_INTERVAL && wait > SMS_INTERVAL / 2, "{wait:?}");

        let long_ago = Instant::now().checked_sub(SMS_INTERVAL).unwrap();
        registry.0.lock().await.get_mut("id").unwrap().sms_sent = Some(long_ago);
        assert_eq!(registry.sms_wait("id").await, None);
    }

    #[test]
    fn a_challenge_ends_when_apple_or_the_guard_stops_the_sign_in() {
        let error = |code| QlError::new(code, "fixture", false);
        for code in [
            ErrorCode::AppleSessionExpired,
            ErrorCode::AppleSignInPaused,
            ErrorCode::AppleAccountLocked,
            ErrorCode::AppleInvalidCredentials,
        ] {
            assert!(ends_challenge(&error(code)), "{code:?}");
        }
        assert!(ends_challenge(
            &error(ErrorCode::AppleEdgeRejected).with_raw_code("HTTP-401")
        ));
        for code in [
            ErrorCode::AppleTwoFactorFailed,
            ErrorCode::AppleSmsUnavailable,
            ErrorCode::EnvAnisetteUnavailable,
        ] {
            assert!(!ends_challenge(&error(code)), "{code:?}");
        }
    }

    #[tokio::test]
    async fn challenge_exhausts_its_operation_budget() {
        let registry = Challenges::default();
        assert!(registry.add("id".to_owned(), fixture()).await);
        for _ in 0..MAX_OPERATIONS {
            assert!(registry.start("id").await.is_some());
            registry.finish("id", None).await;
        }
        assert!(registry.0.lock().await.is_empty());
    }
}
