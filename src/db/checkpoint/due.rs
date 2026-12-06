//! \[DESIGN\] When a checkpoint comes due, and the checkpoint job's work
//! (RULES.md D25). One is due as a transaction ends once enough row changes
//! or bytes were logged since the last (D1137), once a log holding its
//! records in memory takes its share of the budget (D3306), under
//! STORAGE.MAX_BYTES once what it gives back reaches the room the limit
//! leaves free (D3926), or once CHECKPOINT.AFTER_MS has passed with something logged
//! since (D3960).
//!
//! The period is counted on the database's clock (RULES.md D54). It
//! begins as the first transaction after the database opens ends, and
//! again as each checkpoint ends. Something is logged since once the log
//! has grown past where it ended after the last checkpoint's own record,
//! so a database that logs nothing never comes due by time, however many
//! checkpoints it took. One that logged and then went still has no
//! transaction end to find the period over, so the job's thread is asked
//! to look again as it ends, once a period, and asks itself again while
//! something is logged.

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::time::Duration;

use super::super::files::DatabaseFiles;
use super::super::{Database, State};
use crate::error::Result;
use crate::log::Lsn;
use crate::settings::{CHECKPOINT_AFTER_BYTES, CHECKPOINT_AFTER_CHANGES, CHECKPOINT_AFTER_MS};
use crate::sync::lock_builtin;

/// No moment noted yet.
const UNSET: i64 = i64::MIN;

/// Microseconds in a millisecond.
const MICROS_PER_MS: i128 = 1_000;

/// \[DESIGN\] The checkpoints' period on the database's clock (RULES.md
/// D3960). It holds when the period began and when the checkpoint job's
/// thread was last asked to look again, each in the clock's microseconds,
/// and where the log ended after the last checkpoint's record, 0 before
/// the first.
pub(in crate::db) struct Period {
    began: AtomicI64,
    wakes: AtomicI64,
    quiet_to: AtomicU64,
}

impl Default for Period {
    fn default() -> Period {
        Period { began: AtomicI64::new(UNSET), wakes: AtomicI64::new(UNSET), quiet_to: AtomicU64::new(0) }
    }
}

impl Period {
    /// Begins it again at `now`, as a checkpoint ends whose record left
    /// the log ending at `end`.
    pub(super) fn begin(&self, now: i64, end: Lsn) {
        self.began.store(now, Ordering::Relaxed);
        self.quiet_to.store(end.0, Ordering::Relaxed);
    }

    /// Whether a log ending at `end` holds anything logged after the last
    /// checkpoint's record.
    fn logged_by(&self, end: Lsn) -> bool {
        end.0 > self.quiet_to.load(Ordering::Relaxed)
    }

    /// The microseconds since it began, at `now`. Not yet begun, it begins
    /// at `now`. It reads before it writes, so the transactions that end
    /// share the moment's line and none takes it from the others.
    fn elapsed(&self, now: i64) -> i64 {
        let mut began = self.began.load(Ordering::Relaxed);
        if began == UNSET {
            began = self.began.compare_exchange(UNSET, now, Ordering::Relaxed, Ordering::Relaxed).map_or_else(|was| was, |_| now);
        }
        now.saturating_sub(began)
    }

    /// Notes that the job's thread looks at `at`, and returns whether it
    /// must be asked to. It need not if it already looks after `now` and
    /// by `at`, or another transaction just noted a look.
    fn wake(&self, now: i64, at: i64) -> bool {
        let was = self.wakes.load(Ordering::Relaxed);
        if looks_between(was, now, at) {
            return false;
        }
        self.wakes.compare_exchange(was, at, Ordering::Relaxed, Ordering::Relaxed).is_ok()
    }
}

/// Whether a look noted at `was` is still to come after `now`, and comes
/// by `at`.
fn looks_between(was: i64, now: i64, at: i64) -> bool {
    was > now && was <= at
}

/// \[DESIGN\] RULES.md D3960. How long until a checkpoint comes due by
/// CHECKPOINT.AFTER_MS, `period_ms`, with `logged` saying whether
/// anything was logged since the last and `elapsed` giving the
/// microseconds of the period passed. It is none for a period of zero,
/// which takes none by time, or with nothing logged, and zero once due.
/// The log and the clock are read only for a period that runs.
fn left(period_ms: i128, logged: impl FnOnce() -> bool, elapsed: impl FnOnce() -> i64) -> Option<Duration> {
    if period_ms <= 0 || !logged() {
        return None;
    }
    let rest = period_ms.saturating_mul(MICROS_PER_MS).saturating_sub(i128::from(elapsed())).max(0);
    Some(Duration::from_micros(u64::try_from(rest).unwrap_or(u64::MAX)))
}

/// The moment on the clock `left` after `now`, when the job's thread
/// looks again.
fn looked_at(now: i64, left: Duration) -> i64 {
    now.saturating_add(i64::try_from(left.as_micros()).unwrap_or(i64::MAX))
}

/// What a look for a checkpoint finds.
enum Due {
    /// One is due now.
    Now,
    /// One comes due by time `left` from `now`, on the clock of `files`'
    /// database, unless another comes first.
    After { left: Duration, now: i64, files: Arc<DatabaseFiles> },
    /// None is, and none comes by time.
    Not,
}

impl Database {
    /// Whether a checkpoint is due (`due`).
    fn checkpoint_due(&self, at: Option<Lsn>) -> bool {
        matches!(self.due(at), Due::Now)
    }

    /// Asks for the checkpoint job if a checkpoint is due, the log counted
    /// to `at` (`due`). It then tells if checkpoints are overdue
    /// (`overdue.rs`), as each checkpoint taken does. If one comes due by
    /// time later, the job's thread is asked to look again then.
    pub(in crate::db) fn checkpoint_if_due(&self, at: Option<Lsn>) {
        match self.due(at) {
            Due::Now => {
                self.request_checkpoint();
                self.tell_if_overdue();
            }
            Due::After { left, now, files } => self.wake_checkpoint(&files, left, now),
            Due::Not => {}
        }
    }

    /// Asks the checkpoint job's thread to look again `left` after `now`,
    /// unless it already looks by then (RULES.md D3960).
    fn wake_checkpoint(&self, files: &DatabaseFiles, left: Duration, now: i64) {
        if files.checkpointer.period.wake(now, looked_at(now, left)) {
            self.request_checkpoint_after(left);
        }
    }

    /// Whether a checkpoint is due, or comes due by time. It is due when
    /// enough row changes were logged since the last, or enough bytes
    /// written to the side file or the log (RULES.md D1137). The log is
    /// counted to `at`, a commit's record, or else to where a checkpoint
    /// would hold it through (`held_to`, RULES.md D1231). A log that holds
    /// its records in memory has it due too once they take their share of
    /// the budget (RULES.md D3306), and under
    /// STORAGE.MAX_BYTES once what it gives back reaches the room the limit
    /// leaves free (RULES.md D3926). Else, with something logged since the last
    /// checkpoint's record, it comes due once CHECKPOINT.AFTER_MS has
    /// passed (RULES.md D3960).
    fn due(&self, at: Option<Lsn>) -> Due {
        let (Ok(Some(files)), Ok(current)) = (self.files(), self.snapshot()) else { return Due::Not };
        let (changes, bytes) = (current.settings.integer(CHECKPOINT_AFTER_CHANGES), current.settings.integer(CHECKPOINT_AFTER_BYTES));
        let logged =
            current.log.as_deref().map_or(0, |log| current.tx.bytes_since_checkpoint(log, at.unwrap_or_else(|| held_to(&current, log))));
        let written = files.shadows.pending_bytes().max(logged);
        let counted = i128::from(current.tx.since_checkpoint()) >= changes || i128::from(written) >= bytes;
        let held = current.log.as_deref().is_some_and(|log| log.holds_records() && logged >= held_share(&current).max(1));
        let owed = current.files.checkpoint_owed(logged);
        if counted || held || owed {
            return Due::Now;
        }
        let (mut now, period) = (0, &files.checkpointer.period);
        let since = || current.log.as_deref().is_some_and(|log| period.logged_by(log.end()));
        let Some(rest) = left(current.settings.integer(CHECKPOINT_AFTER_MS), since, || {
            now = current.clock.now();
            period.elapsed(now)
        }) else {
            return Due::Not;
        };
        if rest.is_zero() {
            return Due::Now;
        }
        Due::After { left: rest, now, files }
    }
}

/// \[DESIGN\] Where a checkpoint taken now would hold the log through, to
/// which the log is counted when no commit names a position. A following
/// database holds it through the record after the last it replayed, as its
/// checkpoint does, not to the log's end (RULES.md D57, D3306). The records
/// its replica took past that are not yet its, and no checkpoint lets them
/// go, so counting them would find one due after every replay of a
/// member far behind, each taking little.
fn held_to(st: &State, log: &dyn crate::log::Log) -> Lsn {
    match st.tx.held() {
        Some(crate::txn::Held::Following) => Lsn(lock_builtin(&st.tx.following).replayed.0.saturating_add(1)),
        Some(crate::txn::Held::Deposed | crate::txn::Held::Retired | crate::txn::Held::Awaiting) | None => log.end(),
    }
}

/// \[DESIGN\] The bytes of a log held in memory past which a checkpoint
/// is due, a share of the budget (`HELD_LOG_SHARE`, RULES.md D3306).
fn held_share(st: &State) -> u64 {
    u64::try_from(st.memory.limit().checked_div(crate::log::HELD_LOG_SHARE).unwrap_or(0)).unwrap_or(u64::MAX)
}

/// The checkpoint job's work. It takes the checkpoint if one is still due,
/// since one taken meanwhile may have made it due no more, and keeps the
/// outcome. While something is logged that comes due by time, it asks to
/// look again as the period ends (RULES.md D3960).
///
/// # Errors
///
/// The checkpoint's.
pub(in crate::db) fn checkpointed(db: &Database) -> Result<Option<Duration>> {
    if db.checkpoint_due(None) {
        let outcome = db.checkpoint();
        if let Ok(Some(files)) = db.files() {
            *lock_builtin(&files.checkpointer.failure) = outcome.as_ref().err().cloned();
        }
        outcome?;
    }
    Ok(match db.due(None) {
        Due::After { left, now, files } => {
            files.checkpointer.period.wakes.store(looked_at(now, left), Ordering::Relaxed);
            Some(left)
        }
        Due::Now | Due::Not => None,
    })
}

// Unit tests of when a checkpoint comes due by time (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
