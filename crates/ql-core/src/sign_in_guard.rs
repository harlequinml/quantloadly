//! Limits how often this Mac asks Apple to check an Apple ID.
//!
//! Apple locks an account (`-20209`) after too many sign-ins in a short time and does not say how
//! many that is. Other clients report about a dozen within an hour. The limits here stay well
//! below that. They are stored, so restarting the app or the daemon does not lift them.
use std::collections::BTreeMap;

use chrono::{DateTime, Duration, Utc};
use ql_apple::errors::{is_rate_limit, is_verification_refusal};
use ql_store::StateStore;
use ql_types::{ErrorCode, QlError};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::normalize_apple_id;

const SETTING: &str = "sign_in_guard";

/// Sign-ins allowed for one Apple ID, and for all of them together: Apple may also judge the
/// address they come from. Each completed sign-in checks the password twice, before and after the
/// verification code.
const PER_ACCOUNT: Limit = Limit { hour: 3, day: 6 };
const PER_MAC: Limit = Limit { hour: 6, day: 12 };

/// Text messages and calls with a code that Apple is asked for, for one Apple ID.
const CODE_REQUESTS: Limit = Limit { hour: 5, day: 10 };

/// Wrong codes within a day that end the sign-in, whichever sign-ins they were typed in.
const WRONG_CODES: usize = 3;

/// New machine identities per day. Each one is another unknown Mac for Apple.
const IDENTITIES_PER_DAY: usize = 6;

const LONGEST_PAUSE: Duration = Duration::hours(24);

/// How long a refusal makes the next pause longer.
const REFUSAL_MEMORY: Duration = Duration::days(7);

/// Pauses after refusals in a row. The last one repeats. Refusals that Apple does not explain
/// count like wrong account details.
const WRONG_DETAILS: [Duration; 3] = [
    Duration::minutes(1),
    Duration::minutes(15),
    Duration::hours(24),
];
const TURNED_AWAY: [Duration; 2] = [Duration::hours(1), Duration::hours(24)];
const LOCKED: [Duration; 1] = [Duration::hours(24)];

struct Limit {
    hour: usize,
    day: usize,
}

impl Limit {
    /// When the next attempt fits, if it does not fit now. `attempts` is sorted.
    fn full_until(&self, attempts: &[DateTime<Utc>], now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        [
            (self.hour, Duration::hours(1)),
            (self.day, Duration::hours(24)),
        ]
        .into_iter()
        .filter_map(|(count, window)| {
            let first = attempts.len().checked_sub(count)?;
            Some(*attempts.get(first)? + window)
        })
        .filter(|until| *until > now)
        .max()
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct History {
    attempts: Vec<DateTime<Utc>>,
    code_requests: Vec<DateTime<Utc>>,
    /// Wrong codes since the last completed sign-in or pause.
    wrong_codes: Vec<DateTime<Utc>>,
    /// Refusals since the last completed sign-in.
    refusals: usize,
    refused_at: Option<DateTime<Utc>>,
    paused_until: Option<DateTime<Utc>>,
}

/// Keyed by a digest: an address mistyped at sign-in should not stay readable on disk.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Guard {
    accounts: BTreeMap<String, History>,
    identities: Vec<DateTime<Utc>>,
}

fn key(apple_id: &str) -> String {
    hex(&Sha256::digest(normalize_apple_id(apple_id).as_bytes()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

impl Guard {
    fn load(store: &StateStore, now: DateTime<Utc>) -> Result<Self, QlError> {
        let guard = match store.get_setting::<Self>(SETTING) {
            Ok(saved) => saved.unwrap_or_default(),
            // An unreadable record must not block signing in for good.
            Err(error) if error.code == ErrorCode::ConfigInvalid => {
                tracing::warn!(%error, "starting a new sign-in record");
                Self::default()
            }
            Err(error) => return Err(error),
        };
        Ok(guard.current(now))
    }

    /// Changes the record as one step: another process may use it at the same time.
    fn update<R>(
        store: &StateStore,
        now: DateTime<Utc>,
        change: impl FnOnce(&mut Self) -> Result<R, QlError>,
    ) -> Result<R, QlError> {
        store.update_setting(SETTING, |guard: &mut Self| {
            *guard = std::mem::take(guard).current(now);
            change(guard)
        })
    }

    /// The record without what no longer matters.
    fn current(mut self, now: DateTime<Utc>) -> Self {
        // Entries from the future come from a clock that has been corrected since.
        let recent = |at: &DateTime<Utc>| *at <= now && now - *at < Duration::hours(24);
        self.identities.retain(recent);
        self.accounts.retain(|_, history| {
            for times in [
                &mut history.attempts,
                &mut history.code_requests,
                &mut history.wrong_codes,
            ] {
                times.retain(recent);
                times.sort_unstable();
            }
            history.paused_until = history
                .paused_until
                .filter(|until| *until > now && *until - now <= LONGEST_PAUSE);
            history.refused_at = history
                .refused_at
                .filter(|at| *at <= now && now - *at < REFUSAL_MEMORY);
            if history.refused_at.is_none() {
                history.refusals = 0;
            }
            !history.attempts.is_empty()
                || !history.code_requests.is_empty()
                || !history.wrong_codes.is_empty()
                || history.refusals > 0
        });
        self
    }

    fn history(&mut self, apple_id: &str) -> &mut History {
        self.accounts.entry(key(apple_id)).or_default()
    }
}

impl History {
    fn code_limit(&self, now: DateTime<Utc>) -> Result<(), QlError> {
        match CODE_REQUESTS.full_until(&self.code_requests, now) {
            Some(until) => Err(paused(
                "Too many verification codes were requested for this Apple ID.",
                until,
                now,
            )),
            None => Ok(()),
        }
    }
}

fn paused(reason: &str, until: DateTime<Utc>, now: DateTime<Utc>) -> QlError {
    let wait = until - now;
    QlError::new(
        ErrorCode::AppleSignInPaused,
        format!("{reason} Next attempt in {}.", duration_text(wait)),
        false,
    )
    .with_raw_code(wait.num_seconds().max(1).to_string())
}

fn duration_text(wait: Duration) -> String {
    let minutes = wait.num_seconds().max(1).unsigned_abs().div_ceil(60);
    if minutes < 60 {
        format!("{minutes} min")
    } else {
        format!("{} h", minutes.div_ceil(60))
    }
}

/// Fails without contacting anyone if a sign-in with this Apple ID has to wait.
pub(crate) fn check(
    store: &StateStore,
    apple_id: &str,
    by_sms: bool,
    now: DateTime<Utc>,
) -> Result<(), QlError> {
    let guard = Guard::load(store, now)?;
    if let Some(history) = guard.accounts.get(&key(apple_id)) {
        if let Some(until) = history.paused_until {
            return Err(paused(
                "Apple refused the last sign-in with this Apple ID.",
                until,
                now,
            ));
        }
        if let Some(until) = PER_ACCOUNT.full_until(&history.attempts, now) {
            return Err(paused(
                "Too many sign-ins with this Apple ID in a short time.",
                until,
                now,
            ));
        }
        if by_sms {
            history.code_limit(now)?;
        }
    }
    let mut all: Vec<_> = guard
        .accounts
        .values()
        .flat_map(|history| history.attempts.iter().copied())
        .collect();
    all.sort_unstable();
    match PER_MAC.full_until(&all, now) {
        Some(until) => Err(paused(
            "Too many sign-ins from this Mac in a short time.",
            until,
            now,
        )),
        None => Ok(()),
    }
}

/// Counts a sign-in. Call it before the request, so that a crash cannot lose it.
pub(crate) fn record_attempt(
    store: &StateStore,
    apple_id: &str,
    now: DateTime<Utc>,
) -> Result<(), QlError> {
    Guard::update(store, now, |guard| {
        guard.history(apple_id).attempts.push(now);
        Ok(())
    })
}

/// Counts a request for a text message or a call, or fails if there were too many. Call it before
/// the request: Apple may have sent the code even if its answer gets lost.
pub(crate) fn record_code_request(
    store: &StateStore,
    apple_id: &str,
    now: DateTime<Utc>,
) -> Result<(), QlError> {
    Guard::update(store, now, |guard| {
        let history = guard.history(apple_id);
        history.code_limit(now)?;
        history.code_requests.push(now);
        Ok(())
    })
}

/// Counts a wrong code. The third one starts a pause, which is returned as the error to show.
pub(crate) fn record_wrong_code(
    store: &StateStore,
    apple_id: &str,
    now: DateTime<Utc>,
) -> Option<QlError> {
    let counted = Guard::update(store, now, |guard| {
        let history = guard.history(apple_id);
        history.wrong_codes.push(now);
        let last = history.wrong_codes.len() >= WRONG_CODES;
        if last {
            history.wrong_codes.clear();
        }
        Ok(last)
    });
    match counted {
        Ok(false) => None,
        Ok(true) => Some(pause_after_failed_verification(
            store,
            apple_id,
            "Apple refused three verification codes.",
            now,
        )),
        // Without a count the codes cannot be limited.
        Err(error) => Some(error),
    }
}

/// The pauses that a refusal by Apple calls for.
fn pauses_after(error: &QlError) -> Option<&'static [Duration]> {
    match error.code {
        ErrorCode::AppleAccountLocked => Some(&LOCKED),
        _ if is_verification_refusal(error) || is_rate_limit(error) => Some(&TURNED_AWAY),
        ErrorCode::AppleInvalidCredentials => Some(&WRONG_DETAILS),
        // Numbers that the app does not know, such as -36607, "Try again later".
        ErrorCode::AppleGrandSlamUnavailable
        | ErrorCode::AppleEdgeRejected
        | ErrorCode::AppleClientInfoMismatch
        | ErrorCode::AppleTokenPlatformRejected
            if !error.retryable && error.raw_code.is_some() =>
        {
            Some(&WRONG_DETAILS)
        }
        _ => None,
    }
}

pub(crate) fn starts_pause(error: &QlError) -> bool {
    pauses_after(error).is_some()
}

/// Starts a pause if `error` is Apple's refusal of this account, and says so in the message.
pub(crate) fn record_refusal(
    store: &StateStore,
    apple_id: &str,
    error: QlError,
    now: DateTime<Utc>,
) -> QlError {
    let Some(steps) = pauses_after(&error) else {
        return error;
    };
    match pause(store, apple_id, steps, now) {
        Ok(wait) => QlError {
            message: format!(
                "{} Quantloadly pauses sign-in with this Apple ID for {} to protect it.",
                error.message,
                duration_text(wait)
            ),
            ..error
        },
        Err(failure) => {
            tracing::warn!(error = %failure, "could not store the sign-in pause");
            error
        }
    }
}

/// Starts a pause after Apple turned the verification down: several wrong codes, or a right one
/// that Apple did not count.
pub(crate) fn pause_after_failed_verification(
    store: &StateStore,
    apple_id: &str,
    reason: &str,
    now: DateTime<Utc>,
) -> QlError {
    match pause(store, apple_id, &TURNED_AWAY, now) {
        Ok(wait) => paused(reason, now + wait, now),
        Err(error) => error,
    }
}

fn pause(
    store: &StateStore,
    apple_id: &str,
    steps: &[Duration],
    now: DateTime<Utc>,
) -> Result<Duration, QlError> {
    Guard::update(store, now, |guard| {
        let history = guard.history(apple_id);
        let wait = steps
            .get(history.refusals)
            .or(steps.last())
            .copied()
            .unwrap_or(LONGEST_PAUSE);
        history.refusals += 1;
        history.refused_at = Some(now);
        let until = history.paused_until.max(Some(now + wait));
        history.paused_until = until;
        Ok(until.map_or(wait, |until| until - now))
    })
}

/// Whether Apple has refused this account more than once since its last completed sign-in.
pub(crate) fn refused_repeatedly(
    store: &StateStore,
    apple_id: &str,
    now: DateTime<Utc>,
) -> Result<bool, QlError> {
    Ok(Guard::load(store, now)?
        .accounts
        .get(&key(apple_id))
        .is_some_and(|history| history.refusals > 1))
}

/// Forgets refusals after a completed sign-in. The sign-in still counts towards the limits.
///
/// A failure is only logged: losing the finished sign-in would cost the account another one.
pub(crate) fn record_success(store: &StateStore, apple_id: &str, now: DateTime<Utc>) {
    let saved = Guard::update(store, now, |guard| {
        let history = guard.history(apple_id);
        history.refusals = 0;
        history.paused_until = None;
        history.wrong_codes.clear();
        Ok(())
    });
    if let Err(error) = saved {
        tracing::warn!(%error, "could not clear the sign-in pause");
    }
}

/// Counts a new machine identity, or fails if today's are used up. Call it before registering one.
pub(crate) fn record_new_identity(store: &StateStore, now: DateTime<Utc>) -> Result<(), QlError> {
    Guard::update(store, now, |guard| {
        guard.identities.sort_unstable();
        if guard.identities.len() >= IDENTITIES_PER_DAY
            && let Some(oldest) = guard.identities.first()
        {
            return Err(paused(
                "Too many new device identities were registered with Apple today.",
                *oldest + Duration::hours(24),
                now,
            ));
        }
        guard.identities.push(now);
        Ok(())
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const ID: &str = "fixture@example.invalid";

    fn start() -> (StateStore, DateTime<Utc>) {
        (
            StateStore::open_in_memory().unwrap(),
            DateTime::from_timestamp(1_800_000_000, 0).unwrap(),
        )
    }

    fn wait(result: Result<(), QlError>) -> Duration {
        let error = result.unwrap_err();
        assert_eq!(error.code, ErrorCode::AppleSignInPaused);
        assert!(!error.retryable);
        Duration::seconds(error.raw_code.unwrap().parse().unwrap())
    }

    fn refusal(code: ErrorCode, raw: &str) -> QlError {
        QlError::new(code, "refused", false).with_raw_code(raw)
    }

    #[test]
    fn one_account_gets_three_sign_ins_an_hour_and_six_a_day() {
        let (store, now) = start();
        for minute in 0..3 {
            let at = now + Duration::minutes(minute);
            check(&store, ID, false, at).unwrap();
            record_attempt(&store, ID, at).unwrap();
        }
        let third = now + Duration::minutes(2);
        assert_eq!(wait(check(&store, ID, false, third)), Duration::minutes(58));
        // The same address in another spelling is the same account.
        assert!(check(&store, " Fixture@Example.invalid ", false, third).is_err());
        check(&store, "other@example.invalid", false, third).unwrap();

        let later = now + Duration::hours(2);
        for minute in 0..3 {
            let at = later + Duration::minutes(minute);
            check(&store, ID, false, at).unwrap();
            record_attempt(&store, ID, at).unwrap();
        }
        let evening = now + Duration::hours(10);
        assert_eq!(wait(check(&store, ID, false, evening)), Duration::hours(14));
        check(&store, ID, false, now + Duration::hours(24)).unwrap();
    }

    #[test]
    fn many_accounts_share_the_limit_of_the_mac() {
        let (store, now) = start();
        for i in 0..6 {
            let id = format!("fixture{i}@example.invalid");
            check(&store, &id, false, now).unwrap();
            record_attempt(&store, &id, now).unwrap();
        }
        assert_eq!(wait(check(&store, ID, false, now)), Duration::hours(1));
        check(&store, ID, false, now + Duration::hours(1)).unwrap();
    }

    #[test]
    fn refusals_in_a_row_make_the_pause_longer_until_a_sign_in_succeeds() {
        let (store, mut now) = start();
        let wrong = || refusal(ErrorCode::AppleInvalidCredentials, "-22406");
        for expected in [1, 15, 24 * 60, 24 * 60] {
            let error = record_refusal(&store, ID, wrong(), now);
            assert_eq!(error.code, ErrorCode::AppleInvalidCredentials);
            assert!(error.message.contains("pauses sign-in"), "{error}");
            assert_eq!(
                wait(check(&store, ID, false, now)),
                Duration::minutes(expected)
            );
            now += Duration::minutes(expected);
            check(&store, ID, false, now).unwrap();
        }
        assert!(refused_repeatedly(&store, ID, now).unwrap());
        record_success(&store, ID, now);
        assert!(!refused_repeatedly(&store, ID, now).unwrap());
        record_refusal(&store, ID, wrong(), now);
        assert_eq!(wait(check(&store, ID, false, now)), Duration::minutes(1));

        // Refusals are forgotten after a week.
        now += Duration::days(7);
        record_refusal(&store, ID, wrong(), now);
        assert_eq!(wait(check(&store, ID, false, now)), Duration::minutes(1));
    }

    #[test]
    fn only_a_refusal_of_the_account_starts_a_pause() {
        for (error, minutes) in [
            (
                refusal(ErrorCode::AppleAccountLocked, "-20209"),
                Some(24 * 60),
            ),
            (refusal(ErrorCode::AppleEdgeRejected, "HTTP-401"), Some(60)),
            (
                refusal(ErrorCode::AppleGrandSlamUnavailable, "HTTP_429"),
                Some(60),
            ),
            (
                refusal(ErrorCode::AppleTwoFactorFailed, "CODES_LOCKED"),
                Some(60),
            ),
            // "Unable to sign you in. Try again later."
            (
                refusal(ErrorCode::AppleGrandSlamUnavailable, "-36607"),
                Some(1),
            ),
            (
                QlError {
                    retryable: true,
                    ..refusal(ErrorCode::AppleGrandSlamUnavailable, "HTTP_503")
                },
                None,
            ),
            (refusal(ErrorCode::EnvAnisetteUnavailable, "-45061"), None),
            (refusal(ErrorCode::AppleTwoFactorFailed, "-21669"), None),
        ] {
            let (store, now) = start();
            let recorded = record_refusal(&store, ID, error.clone(), now);
            match minutes {
                Some(minutes) => {
                    assert_eq!(
                        wait(check(&store, ID, false, now)),
                        Duration::minutes(minutes)
                    );
                }
                None => {
                    assert_eq!(recorded, error);
                    check(&store, ID, false, now).unwrap();
                }
            }
        }
    }

    #[test]
    fn wrong_codes_add_up_over_several_sign_ins() {
        let (store, now) = start();
        assert!(record_wrong_code(&store, ID, now).is_none());
        assert!(record_wrong_code(&store, ID, now).is_none());
        // Another sign-in starts here: the third code still counts.
        record_attempt(&store, ID, now).unwrap();
        let error = record_wrong_code(&store, ID, now).unwrap();
        assert_eq!(error.code, ErrorCode::AppleSignInPaused);
        assert_eq!(wait(check(&store, ID, false, now)), Duration::hours(1));

        let (store, now) = start();
        record_wrong_code(&store, ID, now);
        record_wrong_code(&store, ID, now);
        record_success(&store, ID, now);
        assert!(record_wrong_code(&store, ID, now).is_none());
    }

    #[test]
    fn code_requests_have_an_hourly_limit() {
        let (store, now) = start();
        for _ in 0..5 {
            check(&store, ID, true, now).unwrap();
            record_code_request(&store, ID, now).unwrap();
        }
        assert_eq!(
            wait(record_code_request(&store, ID, now)),
            Duration::hours(1)
        );
        assert_eq!(wait(check(&store, ID, true, now)), Duration::hours(1));
        // A trusted device can still show a code.
        check(&store, ID, false, now).unwrap();
    }

    #[test]
    fn a_record_of_an_earlier_build_is_still_read() {
        let (store, now) = start();
        let until = now + Duration::hours(3);
        let saved = serde_json::json!({
            "accounts": { key(ID): { "attempts": [now], "refusals": 1, "refused_at": now, "paused_until": until } },
            "identities": [],
        });
        store.set_setting(SETTING, &saved).unwrap();
        assert_eq!(wait(check(&store, ID, false, now)), Duration::hours(3));
    }

    #[test]
    fn a_shorter_pause_does_not_replace_a_longer_one() {
        let (store, now) = start();
        record_refusal(
            &store,
            ID,
            refusal(ErrorCode::AppleAccountLocked, "-20209"),
            now,
        );
        let later = now + Duration::hours(1);
        record_refusal(
            &store,
            ID,
            refusal(ErrorCode::AppleInvalidCredentials, "-20970"),
            later,
        );
        assert_eq!(wait(check(&store, ID, false, later)), Duration::hours(23));
    }

    #[test]
    fn new_identities_have_a_daily_limit() {
        let (store, now) = start();
        for hour in 0..6 {
            record_new_identity(&store, now + Duration::hours(hour)).unwrap();
        }
        let evening = now + Duration::hours(12);
        assert_eq!(
            wait(record_new_identity(&store, evening)),
            Duration::hours(12)
        );
        record_new_identity(&store, now + Duration::hours(24)).unwrap();
    }

    #[test]
    fn a_corrected_clock_or_a_damaged_record_cannot_block_sign_in_for_good() {
        let (store, now) = start();
        let future = now + Duration::days(400);
        for _ in 0..3 {
            record_attempt(&store, ID, future).unwrap();
        }
        record_refusal(
            &store,
            ID,
            refusal(ErrorCode::AppleAccountLocked, "-20209"),
            future,
        );
        check(&store, ID, false, now).unwrap();

        store.set_setting(SETTING, &"damaged").unwrap();
        check(&store, ID, false, now).unwrap();
        record_attempt(&store, ID, now).unwrap();
    }

    #[test]
    fn the_stored_record_does_not_name_the_account() {
        let (store, now) = start();
        record_attempt(&store, ID, now).unwrap();
        let saved: serde_json::Value = store.get_setting(SETTING).unwrap().unwrap();
        assert!(!saved.to_string().contains("fixture"));
    }
}
