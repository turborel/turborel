//! \[EXTENSION\] What a column store table's scans and freezes did of its
//! frozen groups, as INFORMATION_SCHEMA.TABLE_ACTIVITY shows it (RULES.md
//! D2682). They are the groups its scans took up, those they passed over
//! by their summaries, and the rows its freezes moved into groups.
//!
//! They are kept as a table's own counts are (`txn/locks/activity.rs`), in
//! a `Sums` of a stripe for each thread (RULES.md D2640), made as the table
//! is first counted. A scan counts its groups in its own fields
//! (`GroupTally`) and adds them once, as it is dropped, and a freeze adds
//! its rows once, as its group is written. So no group costs an atomic
//! add, and no row does.

use std::sync::{Arc, OnceLock};

use crate::storage::GroupCounts;
use crate::sync::Sums;

/// How many counts a stripe holds. They are, in order, the groups read,
/// the groups passed over, and the rows frozen.
const COUNTS: usize = 3;

/// \[EXTENSION\] A table's counts of its groups, kept by stripe.
#[derive(Debug, Default)]
pub(in crate::engine::rows) struct GroupTallies {
    /// The stripes, made as the table is first counted.
    counts: OnceLock<Sums<COUNTS>>,
}

impl GroupTallies {
    /// Adds `n` to the counts, unless every one of them is 0.
    fn add(&self, n: [u64; COUNTS]) {
        if n.iter().any(|&count| count != 0) {
            self.counts.get_or_init(|| Sums::new(crate::txn::counted_stripes())).add(n);
        }
    }

    /// `rows` more rows frozen into a group.
    pub(in crate::engine::rows) fn froze(&self, rows: usize) {
        self.add([0, 0, u64::try_from(rows).unwrap_or(u64::MAX)]);
    }

    /// The counts now, the stripes summed, all 0 of a table never counted.
    pub(in crate::engine::rows) fn now(&self) -> GroupCounts {
        let [groups_read, groups_skipped, rows_frozen] = self.counts.get().map_or([0; COUNTS], Sums::sums);
        GroupCounts { groups_read, groups_skipped, rows_frozen }
    }
}

/// \[EXTENSION\] The groups one scan took up and passed over, added to its
/// table's counts once, as it is dropped.
pub(in crate::engine::rows) struct GroupTally {
    /// The table's counts.
    tallies: Arc<GroupTallies>,
    /// The groups taken up.
    read: u64,
    /// The groups passed over.
    skipped: u64,
}

impl GroupTally {
    /// The tally of a scan of the table whose counts are `tallies`.
    pub(in crate::engine::rows) fn of(tallies: &Arc<GroupTallies>) -> GroupTally {
        GroupTally { tallies: Arc::clone(tallies), read: 0, skipped: 0 }
    }

    /// One group more taken up, if `read`, or else passed over.
    pub(in crate::engine::rows) fn group(&mut self, read: bool) {
        let count = if read { &mut self.read } else { &mut self.skipped };
        *count = count.saturating_add(1);
    }
}

impl Drop for GroupTally {
    fn drop(&mut self) {
        self.tallies.add([self.read, self.skipped, 0]);
    }
}

// Unit tests of a table's counts of its groups (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [EXTENSION] RULES.md D2682. A scan's groups are added to
    /// the table's counts once, as it is dropped, those read apart from
    /// those passed over; a freeze adds its rows; a table never counted
    /// shows all 0.
    #[test]
    fn a_scans_groups_are_counted_once_as_it_is_dropped() {
        let tallies = Arc::new(GroupTallies::default());
        assert_eq!(tallies.now(), GroupCounts::default());
        let mut tally = GroupTally::of(&tallies);
        tally.group(true);
        tally.group(false);
        tally.group(false);
        assert_eq!(tallies.now(), GroupCounts::default(), "not yet dropped");
        drop(tally);
        tallies.froze(7);
        assert_eq!(tallies.now(), GroupCounts { groups_read: 1, groups_skipped: 2, rows_frozen: 7 });
    }
}
