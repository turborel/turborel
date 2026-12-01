//! \[EXTENSION\] A session's counts of what its statements did, which a
//! server's INFORMATION_SCHEMA.SERVER sums over every session (RULES.md
//! D1487). They are the rows its scans read, the rows its data changes
//! wrote, and when its last call ended. Only the session's own threads
//! write them, its statement's and the workers of its parallel parts, each
//! by one relaxed add or store on the session's own block. So no two
//! sessions ever write one cache line, and nothing is locked. The
//! database's sum folds every session's block as it is read
//! (`db/database/counts.rs`).

use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};

/// A call's end not yet seen, as `SessionCounts::ended` holds it.
const NONE_ENDED: i64 = i64::MIN;

/// A session's counts, alone on their cache lines, a pair of 64-byte
/// lines as a processor's adjacent-line prefetcher moves them (RULES.md
/// D782), so two sessions' blocks allocated side by side share none.
#[repr(align(128))]
#[derive(Debug)]
pub struct SessionCounts {
    /// The rows its scans read.
    read: AtomicU64,
    /// The rows its data changes wrote, as each one's ROW_COUNT says.
    written: AtomicU64,
    /// When its last call ended, as a timestamp's instant, or `NONE_ENDED`.
    ended: AtomicI64,
}

impl Default for SessionCounts {
    fn default() -> Self {
        SessionCounts { read: AtomicU64::new(0), written: AtomicU64::new(0), ended: AtomicI64::new(NONE_ENDED) }
    }
}

/// What a session's counts, or the sum of many, hold at one moment.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counted {
    /// The rows scans read.
    pub rows_read: u64,
    /// The rows data changes wrote.
    pub rows_written: u64,
    /// When the last call ended, as a timestamp's instant, if one did.
    pub last_ended: Option<i64>,
}

impl Counted {
    /// Its counts and `other`'s added, the later end kept.
    #[must_use]
    pub fn plus(self, other: Counted) -> Counted {
        Counted {
            rows_read: self.rows_read.saturating_add(other.rows_read),
            rows_written: self.rows_written.saturating_add(other.rows_written),
            last_ended: self.last_ended.max(other.last_ended),
        }
    }
}

impl SessionCounts {
    /// `rows` more rows read by its scans.
    pub(crate) fn read(&self, rows: u64) {
        self.read.fetch_add(rows, Ordering::Relaxed);
    }

    /// The rows its scans read.
    pub(crate) fn rows_read(&self) -> u64 {
        self.read.load(Ordering::Relaxed)
    }

    /// `rows` more rows written by a data change.
    pub(crate) fn wrote(&self, rows: usize) {
        self.written.fetch_add(u64::try_from(rows).unwrap_or(u64::MAX), Ordering::Relaxed);
    }

    /// Its last call ended at `utc`, a timestamp's instant.
    pub(crate) fn ended_at(&self, utc: i64) {
        self.ended.store(utc, Ordering::Relaxed);
    }

    /// Its counts now.
    pub fn now(&self) -> Counted {
        let ended = self.ended.load(Ordering::Relaxed);
        Counted {
            rows_read: self.rows_read(),
            rows_written: self.written.load(Ordering::Relaxed),
            last_ended: (ended != NONE_ENDED).then_some(ended),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [EXTENSION] RULES.md D1487. A session's counts add the rows
    /// read and written, keep the last end, and show none before one. A sum
    /// adds the counts and keeps the later end, one of none taking the
    /// other's.
    #[test]
    fn a_sessions_counts_add_up_and_keep_the_last_end() {
        let counts = SessionCounts::default();
        assert_eq!(counts.now(), Counted::default());
        counts.read(3);
        counts.read(2);
        counts.wrote(4);
        counts.ended_at(-7);
        counts.ended_at(9);
        assert_eq!(counts.now(), Counted { rows_read: 5, rows_written: 4, last_ended: Some(9) });
        let other = Counted { rows_read: 1, rows_written: 0, last_ended: Some(3) };
        assert_eq!(counts.now().plus(other), Counted { rows_read: 6, rows_written: 4, last_ended: Some(9) });
        assert_eq!(Counted::default().plus(other).last_ended, Some(3), "none takes the other's");
    }
}
