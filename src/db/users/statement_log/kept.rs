//! \[EXTENSION\] The entries of the log of statements, as the database
//! keeps them (RULES.md D2984 to D2986). They are in memory, in the order
//! of their records' positions, and at the end of each checkpoint's image.
//!
//! An entry is appended under the checkpoint's gate, as every change a
//! checkpoint writes is (`db/checkpoint.rs`), and taken in as its record's
//! position is known. So a checkpoint's image holds every entry whose
//! record is before the position it holds every change before, and no
//! other (`State::image_of`). Opened from an image, the entries are its,
//! and a record replayed is taken only from that position on (`floor`),
//! as a following database replays records the image holds already. A
//! database with no log numbers its entries itself, on from its floor.
//!
//! Retention removes the oldest entries first: those that ended more than
//! STATEMENT_LOG.RETAIN_DAYS ago, and then those past
//! STATEMENT_LOG.RETAIN_BYTES (RULES.md D2986). It is applied as an entry
//! is taken in, as the log is read and as an image is made, so each
//! member of a group of replicas applies it as it replays.
//!
//! ```text
//! image's end:  statement logs u32, each user (str),
//!               entries u32, each position u64, entry (`put_logged`)
//! ```

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use super::{LoggedStatement, logged, put_logged};
use crate::bytes::{Put, Reader, count_of};
use crate::error::Result;
use crate::log::Lsn;
use crate::log::record::{Change, Record};
use crate::sync::lock_builtin;
use crate::txn::NO_TRANSACTION;

/// Microseconds in a day, as STATEMENT_LOG.RETAIN_DAYS counts them.
const MICROS_PER_DAY: i64 = 86_400_000_000;

/// An entry and the position of its record.
pub(crate) type Positioned = (u64, Arc<LoggedStatement>);

/// \[EXTENSION\] The bounds of the log of statements, and the time they
/// are judged at (RULES.md D2986).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Retention {
    /// STATEMENT_LOG.RETAIN_DAYS, 0 for no bound by age.
    pub(crate) days: u64,
    /// STATEMENT_LOG.RETAIN_BYTES, 0 for no bound by size.
    pub(crate) bytes: u64,
    /// Now, in microseconds from 1970, by the database's clock.
    pub(crate) now: i64,
}

impl Retention {
    /// The earliest end an entry kept may have, none if no age bounds it.
    /// A bound past what a time holds is none.
    fn earliest(self) -> Option<i64> {
        let span = i64::try_from(self.days).ok().and_then(|d| d.checked_mul(MICROS_PER_DAY)).filter(|&s| s > 0)?;
        Some(self.now.saturating_sub(span))
    }
}

/// What the store holds.
#[derive(Debug, Default)]
struct Kept {
    /// The entries, by position.
    entries: VecDeque<Positioned>,
    /// Their bytes, as STATEMENT_LOG.RETAIN_BYTES counts them.
    bytes: u64,
    /// The least position a record replayed is taken at.
    floor: u64,
}

impl Kept {
    /// Takes `entry` in at `at`, in order of position.
    fn insert(&mut self, at: u64, entry: Arc<LoggedStatement>) {
        let place = self.entries.partition_point(|(p, _)| *p < at);
        self.bytes = self.bytes.saturating_add(entry.bytes());
        self.entries.insert(place, (at, entry));
        self.floor = self.floor.max(at.saturating_add(1));
    }

    /// Removes the oldest entries `keep` does not keep.
    fn trim(&mut self, keep: Retention) {
        let earliest = keep.earliest();
        while let Some((_, oldest)) = self.entries.front() {
            let aged = earliest.is_some_and(|e| oldest.ended < e);
            let over = keep.bytes != 0 && self.bytes > keep.bytes;
            if !aged && !over {
                break;
            }
            self.bytes = self.bytes.saturating_sub(oldest.bytes());
            self.entries.pop_front();
        }
    }
}

/// \[EXTENSION\] The entries of the log of statements, shared by every
/// snapshot of the database (RULES.md D2985).
#[derive(Debug, Default)]
pub struct StatementLog {
    kept: Mutex<Kept>,
}

impl StatementLog {
    /// Appends `entry` to `log`, if the database has one, and takes it in
    /// at its record's position, or at the next of its own if not. It is
    /// called under the checkpoint's gate. Returns the position to sync.
    ///
    /// # Errors
    ///
    /// SQLCODE -900 if its text is past what a record holds; the log's, if
    /// it cannot append the record.
    pub(crate) fn append(&self, log: Option<&dyn crate::log::Log>, entry: LoggedStatement, keep: Retention) -> Result<Option<Lsn>> {
        let entry = Arc::new(entry);
        let at = match log {
            Some(log) => {
                let record = Record { tx: NO_TRANSACTION, change: Change::StatementLogged(Arc::clone(&entry)) };
                record.sized()?;
                Some(log.append(&record.encode())?)
            }
            None => None,
        };
        let mut kept = lock_builtin(&self.kept);
        let position = at.map_or(kept.floor, |p| p.0);
        kept.insert(position, entry);
        kept.trim(keep);
        Ok(at)
    }

    /// Takes in `entry`, replayed from its record at `at`, unless the image
    /// it was opened from holds it already.
    pub(crate) fn replayed(&self, at: Lsn, entry: &Arc<LoggedStatement>, keep: Retention) {
        let mut kept = lock_builtin(&self.kept);
        if at.0 >= kept.floor {
            kept.insert(at.0, Arc::clone(entry));
            kept.trim(keep);
        }
    }

    /// Every entry `keep` keeps, oldest first, those it does not removed.
    pub(crate) fn all(&self, keep: Retention) -> Vec<Positioned> {
        let mut kept = lock_builtin(&self.kept);
        kept.trim(keep);
        kept.entries.iter().cloned().collect()
    }

    /// Holds `entries`, an image's, in place of any, and takes records
    /// replayed from `floor` on.
    pub(crate) fn install(&self, entries: &[Positioned], floor: u64) {
        let mut kept = lock_builtin(&self.kept);
        kept.entries = entries.iter().cloned().collect();
        kept.bytes = entries.iter().fold(0, |sum, (_, e)| sum.saturating_add(e.bytes()));
        kept.floor = floor;
    }
}

/// Writes the users whose log is on and the entries at an image's end.
pub(crate) fn put_kept(out: &mut Vec<u8>, users: &[String], entries: &[Positioned]) {
    out.put_u32(count_of(users.len()));
    for user in users {
        out.put_str(user);
    }
    out.put_u32(count_of(entries.len()));
    for (at, entry) in entries {
        out.put_u64(*at);
        put_logged(out, entry);
    }
}

/// What `put_kept` wrote, or none of an older image that ends before them.
///
/// # Errors
///
/// SQLCODE -916 if the bytes end too soon or keep no SQLSTATE.
pub(crate) fn statement_logs(r: &mut Reader<'_>) -> Result<(Vec<String>, Vec<Positioned>)> {
    if r.at_end() {
        return Ok((Vec::new(), Vec::new()));
    }
    let users = (0..r.u32()?).map(|_| r.str()).collect::<Result<_>>()?;
    let entries = (0..r.u32()?).map(|_| Ok((r.u64()?, Arc::new(logged(r)?)))).collect::<Result<_>>()?;
    Ok((users, entries))
}

// Unit tests of the store's order, floor and retention (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::SqlState;

    /// An entry of `user` that ended at `ended`, of a text of `length`
    /// bytes.
    fn entry(user: &str, ended: i64, length: usize) -> LoggedStatement {
        LoggedStatement {
            user: user.into(),
            text: "x".repeat(length),
            began: ended,
            ended,
            state: SqlState::SUCCESSFUL_COMPLETION,
            rows: 0,
        }
    }

    /// No bound at `now`.
    fn unbounded(now: i64) -> Retention {
        Retention { days: 0, bytes: 0, now }
    }

    /// The positions `log` holds.
    fn positions(log: &StatementLog, keep: Retention) -> Vec<u64> {
        log.all(keep).into_iter().map(|(at, _)| at).collect()
    }

    /// Verifies: [EXTENSION] RULES.md D2985. Entries taken in out of order
    /// are held in order of position. One replayed below the floor an
    /// image left is not taken again; one at or past it is, once. With no
    /// log, entries are numbered on from the floor.
    #[test]
    fn entries_are_held_by_position_and_replayed_once() {
        let log = StatementLog::default();
        log.install(&[(3, Arc::new(entry("A", 0, 1)))], 10);
        let keep = unbounded(0);
        log.replayed(Lsn(9), &Arc::new(entry("A", 0, 1)), keep);
        log.replayed(Lsn(12), &Arc::new(entry("A", 0, 1)), keep);
        log.replayed(Lsn(11), &Arc::new(entry("A", 0, 1)), keep);
        log.replayed(Lsn(12), &Arc::new(entry("A", 0, 1)), keep);
        assert_eq!(positions(&log, keep), [3, 12], "11 is under the floor 12 left");
        log.append(None, entry("B", 0, 1), keep).unwrap();
        assert_eq!(positions(&log, keep), [3, 12, 13]);
        let mut kept = lock_builtin(&log.kept);
        kept.insert(5, Arc::new(entry("C", 0, 1)));
        assert_eq!(kept.entries.iter().map(|(at, _)| *at).collect::<Vec<_>>(), [3, 5, 12, 13], "in order");
        assert_eq!(kept.floor, 14);
    }

    /// Verifies: [EXTENSION] RULES.md D2986. Of the bounds by age and by
    /// size, each alone removes the oldest entries: by age those that
    /// ended before now less the days, the one ending at that instant kept;
    /// by size the oldest until the rest fit, one that fits exactly kept.
    /// With both 0, nothing is removed. A bound of days past what a time
    /// holds bounds nothing.
    #[test]
    fn retention_removes_the_oldest_by_age_or_by_size() {
        let size = entry("A", 0, 10).bytes();
        let fill = || {
            let log = StatementLog::default();
            for ended in [0, MICROS_PER_DAY, 2 * MICROS_PER_DAY] {
                log.append(None, entry("A", ended, 10), unbounded(0)).unwrap();
            }
            log
        };
        let now = 3 * MICROS_PER_DAY;
        assert_eq!(positions(&fill(), unbounded(now)), [0, 1, 2], "no bound");
        assert_eq!(positions(&fill(), Retention { days: 2, bytes: 0, now }), [1, 2], "by age, the one at the bound kept");
        assert_eq!(positions(&fill(), Retention { days: 1, bytes: 0, now }), [2]);
        assert_eq!(positions(&fill(), Retention { days: 0, bytes: 2 * size, now }), [1, 2], "by size, fitting exactly");
        assert_eq!(positions(&fill(), Retention { days: 0, bytes: 2 * size - 1, now }), [2]);
        assert_eq!(positions(&fill(), Retention { days: u64::MAX, bytes: 0, now }), [0, 1, 2], "past a time");
        assert_eq!(positions(&fill(), Retention { days: 2, bytes: size, now }), [2], "both, each alone");
    }

    /// Verifies: [EXTENSION] RULES.md D2985. The users and the entries read
    /// back from an image's end as written, and an image that ends before
    /// them gives none.
    #[test]
    fn an_images_end_reads_back_as_written() {
        let entries = vec![(7, Arc::new(entry("A", 1, 3))), (9, Arc::new(entry("B", 2, 0)))];
        let mut out = Vec::new();
        put_kept(&mut out, &["A".to_owned()], &entries);
        let (users, read) = statement_logs(&mut Reader::new(&out, "image")).unwrap();
        assert_eq!((users, read), (vec!["A".to_owned()], entries));
        assert_eq!(statement_logs(&mut Reader::new(&[], "image")).unwrap(), (Vec::new(), Vec::new()));
    }
}
