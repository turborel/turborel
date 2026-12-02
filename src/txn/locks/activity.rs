//! \[EXTENSION\] What is done to a table, as INFORMATION_SCHEMA.TABLE_ACTIVITY
//! shows it (RULES.md D2680). The counts are the scans of the table begun,
//! the rows they read, and the rows inserted, updated and deleted. They
//! are kept with the table's lock, which every snapshot that knows the
//! table shares, and live as long as it does.
//!
//! The counts are a `Sums` (RULES.md D2640), each thread adding to a stripe
//! of its own, all five of a stripe on one pair of cache lines. A scan adds
//! once, as it ends, the rows it counted in its own fields, and a
//! statement's writes of a table add once, as what they resolved of it is
//! dropped (`txn/writing.rs`), so a row read or written costs no atomic
//! add (RULES.md D2681). The stripes are made as the table is first
//! counted, so a table never scanned or written since the database was
//! opened costs no line. A read sums the stripes, and takes no lock.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};

use super::fast::STRIPES as HOLD_STRIPES;
use crate::sync::Sums;

/// How many counts a stripe holds. They are, in order, the scans begun,
/// the rows they read, and the rows inserted, updated and deleted.
const COUNTS: usize = 5;

/// \[DESIGN\] RULES.md D2681. The stripes of a table's counts, and of the
/// counts its engine keeps of it. The threads that count a table at once
/// are at most the processors, so there is one stripe a processor online,
/// the most the process may be given, as the stripes are made once
/// (RULES.md D2520). There are no more than the stripes the table's lock
/// takes its writers' shared holds in (`fast.rs`), since threads that
/// meet there meet as often whatever is counted here.
pub(crate) fn stripes() -> usize {
    let most = usize::try_from(HOLD_STRIPES).unwrap_or(usize::MAX);
    crate::threads::online().clamp(1, most)
}

/// \[EXTENSION\] What a table's counts hold at one moment (RULES.md D2680).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TableCounts {
    /// The scans of the table begun, each scan of a statement once.
    pub scans: u64,
    /// The rows those scans read.
    pub rows_read: u64,
    /// The rows inserted.
    pub inserted: u64,
    /// The rows updated.
    pub updated: u64,
    /// The rows deleted.
    pub deleted: u64,
}

/// \[EXTENSION\] The rows one statement wrote of a table, by kind, counted
/// as it writes them and added to the table's counts once.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Wrote {
    /// The rows inserted.
    pub(crate) inserted: u64,
    /// The rows updated.
    pub(crate) updated: u64,
    /// The rows deleted.
    pub(crate) deleted: u64,
}

impl Wrote {
    /// `rows` rows inserted together, as a batch or a group.
    pub(crate) fn inserted(rows: usize) -> Wrote {
        Wrote { inserted: u64::try_from(rows).unwrap_or(u64::MAX), ..Wrote::default() }
    }

    /// One row more inserted.
    pub(crate) fn one_inserted(&mut self) {
        self.inserted = self.inserted.saturating_add(1);
    }

    /// One row more updated.
    pub(crate) fn one_updated(&mut self) {
        self.updated = self.updated.saturating_add(1);
    }

    /// One row more deleted.
    pub(crate) fn one_deleted(&mut self) {
        self.deleted = self.deleted.saturating_add(1);
    }
}

/// \[EXTENSION\] A table's counts, kept by stripe, as the module says.
#[derive(Debug, Default)]
pub(crate) struct TableActivity {
    /// The stripes, made as the table is first counted.
    counts: OnceLock<Sums<COUNTS>>,
    /// What the stripes summed to as the counts last began again
    /// (`restart`), taken from every sum read. The stripes only grow, so
    /// counts begin again with no write to them.
    since: [AtomicU64; COUNTS],
    /// When its counts began, in microseconds from 1970, or 0 for as the
    /// database's counts did (RULES.md D2550).
    begun: AtomicI64,
}

impl TableActivity {
    /// The stripes, made now if they were not.
    fn sums(&self) -> &Sums<COUNTS> {
        self.counts.get_or_init(|| Sums::new(stripes()))
    }

    /// Adds `n` to the counts, unless every one of them is 0.
    fn add(&self, n: [u64; COUNTS]) {
        if n.iter().any(|&count| count != 0) {
            self.sums().add(n);
        }
    }

    /// `scans` more scans begun, which read `rows` rows.
    pub(crate) fn scanned(&self, scans: u64, rows: u64) {
        self.add([scans, rows, 0, 0, 0]);
    }

    /// The rows `wrote` says written.
    pub(crate) fn wrote(&self, wrote: Wrote) {
        self.add([0, 0, wrote.inserted, wrote.updated, wrote.deleted]);
    }

    /// The stripes summed, all 0 if they were never made.
    fn summed(&self) -> [u64; COUNTS] {
        self.counts.get().map_or([0; COUNTS], Sums::sums)
    }

    /// The counts now, those since they last began again, all 0 of a table
    /// never counted.
    pub(crate) fn now(&self) -> TableCounts {
        let mut n = self.summed();
        for (count, since) in n.iter_mut().zip(&self.since) {
            *count = count.saturating_sub(since.load(Ordering::Relaxed));
        }
        let [scans, rows_read, inserted, updated, deleted] = n;
        TableCounts { scans, rows_read, inserted, updated, deleted }
    }

    /// \[EXTENSION\] RULES.md D2683, D2550. Begins the counts again at 0
    /// at `now`, as the lock is given to a table made, which a table of its
    /// name dropped may have held. No statement writes the table meanwhile,
    /// its name being held by the statement making it.
    pub(crate) fn made_at(&self, now: i64) {
        self.restart();
        self.begun.store(now, Ordering::Relaxed);
    }

    /// The counts begun again at 0, when they began left as it was.
    fn restart(&self) {
        for (since, count) in self.since.iter().zip(self.summed()) {
            since.store(count, Ordering::Relaxed);
        }
    }

    /// \[EXTENSION\] RULES.md D2683, D2550. Begins the counts again at
    /// `from`'s, as a table renamed takes the lock of its new name and
    /// keeps its counts and when they began.
    pub(crate) fn carry(&self, from: &TableActivity) {
        self.begin_at(from.now());
        self.begun.store(from.begun.load(Ordering::Relaxed), Ordering::Relaxed);
    }

    /// \[EXTENSION\] RULES.md D2550. When its counts began, `database`'s
    /// for counts begun as the database's were.
    pub(crate) fn since(&self, database: i64) -> i64 {
        match self.begun.load(Ordering::Relaxed) {
            0 => database,
            begun => begun,
        }
    }

    /// \[EXTENSION\] RULES.md D2550. Its counts begin, as to when, at
    /// `now`, as a clock given makes every count's time begin by it.
    pub(crate) fn restamp(&self, now: i64) {
        self.begun.store(now, Ordering::Relaxed);
    }

    /// \[EXTENSION\] RULES.md D2683. Begins the counts again at `counts`,
    /// as ALTER TABLE's copy of a table's rows, which changes no SQL-data,
    /// leaves them as they were before it.
    pub(crate) fn begin_at(&self, counts: TableCounts) {
        self.restart();
        let TableCounts { scans, rows_read, inserted, updated, deleted } = counts;
        self.add([scans, rows_read, inserted, updated, deleted]);
    }

    /// Whether its stripes were made, as they are once it is first counted.
    #[cfg(test)]
    fn made(&self) -> bool {
        self.counts.get().is_some()
    }
}

// Unit tests of a table's counts (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [EXTENSION] RULES.md D2680, D2681. A table never counted
    /// shows all 0 and has made no stripe; adding nothing makes none; a
    /// scan and writes add each to its own count, the threads that first
    /// count at once all counted.
    #[test]
    fn a_tables_counts_add_apart_and_are_made_as_first_counted() {
        let activity = std::sync::Arc::new(TableActivity::default());
        assert_eq!(activity.now(), TableCounts::default());
        activity.scanned(0, 0);
        activity.wrote(Wrote::default());
        assert!(!activity.made(), "nothing counted, no stripe made");
        // The threads first count together, each making the stripes or
        // waiting for the one making them, and none of their counts is lost.
        let together = std::sync::Arc::new(std::sync::Barrier::new(4));
        let threads: Vec<_> = (0..4_u32)
            .map(|_| {
                let (activity, together) = (std::sync::Arc::clone(&activity), std::sync::Arc::clone(&together));
                std::thread::spawn(move || {
                    together.wait();
                    activity.scanned(1, 10);
                    activity.wrote(Wrote { inserted: 3, updated: 2, deleted: 1 });
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        assert!(activity.made());
        assert_eq!(activity.now(), TableCounts { scans: 4, rows_read: 40, inserted: 12, updated: 8, deleted: 4 });
    }

    /// Verifies: [EXTENSION] RULES.md D2683, D2550. Counts begun again read
    /// 0 and count on from there, telling when the table was made; counts
    /// carried read what they were carried from, and when those began, and
    /// count on too; a restart of counts never made makes none.
    #[test]
    fn counts_begin_again_at_zero_or_carried() {
        let activity = TableActivity::default();
        activity.made_at(7);
        assert!(!activity.made(), "nothing to begin again");
        activity.scanned(2, 20);
        activity.wrote(Wrote { inserted: 5, updated: 0, deleted: 1 });
        activity.restart();
        assert_eq!(activity.now(), TableCounts::default(), "begun again");
        assert_eq!(activity.since(3), 7, "begun when it was made");
        activity.wrote(Wrote::inserted(3));
        assert_eq!(activity.now(), TableCounts { inserted: 3, ..TableCounts::default() });
        let renamed = TableActivity::default();
        renamed.scanned(9, 9);
        renamed.carry(&activity);
        assert_eq!(renamed.now(), TableCounts { inserted: 3, ..TableCounts::default() }, "carried, its own dropped");
        renamed.scanned(1, 4);
        assert_eq!(renamed.now(), TableCounts { scans: 1, rows_read: 4, inserted: 3, ..TableCounts::default() });
        assert_eq!(renamed.since(3), 7, "carried with its counts");
    }

    /// Verifies: [EXTENSION] RULES.md D2550. A table's counts begun as the
    /// database's were tell the database's time; made, they tell when it
    /// was made; a clock given moves it.
    #[test]
    fn a_tables_counts_tell_when_they_began() {
        let activity = TableActivity::default();
        assert_eq!(activity.since(5), 5, "as the database's");
        activity.made_at(9);
        assert_eq!(activity.since(5), 9, "as the table was made");
        activity.restamp(11);
        assert_eq!(activity.since(5), 11, "as the clock was given");
    }

    /// Verifies: [DESIGN] RULES.md D2681. A table's counts take a stripe a
    /// processor, at least one, and no more than its lock's stripes of
    /// shared holds.
    #[test]
    fn a_tables_stripes_are_the_processors_at_most_the_locks() {
        let most = usize::try_from(HOLD_STRIPES).unwrap();
        assert_eq!(stripes(), crate::threads::online().clamp(1, most));
        assert!((1..=most).contains(&stripes()));
    }
}
