//! \[EXTENSION\] Connecting again to a server whose database is opened
//! again in place (RULES.md D2918). Such a server refuses a login with
//! SQLSTATE 08T02 until the database is open, as its node starts, is
//! deposed or takes over, and then takes it. So a round of the hosts that
//! kept none, one of them refusing so, is made again within the connect
//! timeout. Each wait is the longer of twice the one before and the time
//! the round took, so the rounds cost the server no more than half the
//! time, and the last wait ends by the timeout. With no connect timeout
//! there is no bound to keep, and no round is made again.

use std::time::Duration;

use turborel::error::SqlState;
use turborel_protocol::Failure;

/// \[EXTENSION\] Whether `failure` refuses a login while the database is
/// opened again, to be made again once it is open (RULES.md D2918).
pub(crate) fn reopening(failure: &Failure) -> bool {
    failure.sqlstate == SqlState::REOPENING.as_str()
}

/// The wait before the next round, after one that took `round` and the
/// wait `before`.
pub(super) fn pause(before: Duration, round: Duration) -> Duration {
    before.saturating_mul(2).max(round)
}

/// Whether the round that `tried` is made again after waiting `pause`, as
/// one host refused for a reopen and the wait ends within `limit` of the
/// first round's start, `spent` ago.
pub(super) fn again(tried: &[(String, Failure)], (spent, pause): (Duration, Duration), limit: Option<Duration>) -> bool {
    let within = limit.is_some_and(|limit| spent.saturating_add(pause) < limit);
    within && tried.iter().any(|(_, failure)| reopening(failure))
}

#[cfg(test)]
mod tests {
    use turborel::error::{Code, SqlError};

    use super::*;

    /// A failure of SQLSTATE `state`.
    fn of(state: SqlState) -> (String, Failure) {
        ("a".to_owned(), Failure::from(&SqlError::new(Code::Connection, "refused").with_state(state)))
    }

    /// Verifies: [EXTENSION] RULES.md D2918. A round is made again only if a
    /// host refused for a reopen, by its SQLSTATE alone, and the wait ends
    /// within the connect timeout; never with no timeout, and never for
    /// another refusal, as one past a limit or one not to be retried. Each
    /// wait doubles, or is the round's time if that is longer.
    #[test]
    fn a_round_refused_for_a_reopen_is_made_again_within_the_timeout() {
        let second = Duration::from_secs(1);
        let reopened = [of(SqlState::CONNECTION_REJECTED), of(SqlState::REOPENING)];
        assert!(again(&reopened, (second, second), Some(second * 3)));
        assert!(!again(&reopened, (second * 2, second), Some(second * 3)), "the wait would end at the timeout");
        assert!(!again(&reopened, (Duration::ZERO, Duration::ZERO), None), "no bound to keep");
        for other in [SqlState::CONNECTION_REJECTED, SqlState::REFUSED_NOT_RETRIED, SqlState::CONNECTION_FAILURE] {
            assert!(!again(&[of(other)], (Duration::ZERO, Duration::ZERO), Some(second)), "{other:?}");
        }
        let millis = Duration::from_millis;
        assert_eq!(pause(Duration::ZERO, millis(3)), millis(3), "the round's time first");
        assert_eq!(pause(millis(3), millis(1)), millis(6), "then doubled");
        assert_eq!(pause(millis(6), millis(20)), millis(20), "or the round's, if longer");
    }
}
