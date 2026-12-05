//! \[EXTENSION\] The rows the members of a replica group told they read of
//! a node of a part spread to them (RULES.md D2645). A member runs its
//! morsels of a spread pipeline (`exec/parallel/remote/served.rs`) and
//! tells, with each morsel's end, the rows its scans read in the part so
//! far (`exec/parallel/remote/progressed.rs`). The node keeps the latest
//! each member told, beside its own count, so a reader sees how far each
//! member has gone. A member tells counts that only grow, so the latest is
//! the most, and one told out of order changes nothing. A member of an
//! older build gives its morsels and tells no count, and its rows are
//! kept as not known, never as none.
//!
//! The node's feeder of each member notes too, with each message it takes
//! in, the bytes the member sent so far and the time from the feed's
//! start to that message (RULES.md D3575). So a member's part ended still
//! shows how long it ran and what it moved, frozen at its last message, as
//! long as the statement holds the node.

use std::sync::Mutex;

use crate::sync::lock_builtin;

/// \[EXTENSION\] What one member told of a node, and what its feed moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Told {
    /// The member's number.
    pub member: u64,
    /// The most rows it told it read, none if it told no count.
    pub rows: Option<u64>,
    /// The microseconds from its feed's start to the last message taken
    /// in, and the bytes its messages held, none before any (RULES.md
    /// D3575).
    pub moved: Option<(u64, u64)>,
}

/// \[EXTENSION\] What each member told of one node, as the module says,
/// each with whether it gave a morsel yet. One whose feed moved bytes
/// before it gave one is not shown until it does, so a member shown has
/// told its rows, or that it tells none.
#[derive(Debug, Default)]
pub struct Members(Mutex<Vec<(Told, bool)>>);

impl Members {
    /// The member `member`'s entry in `kept`, added if it has none.
    fn entry(kept: &mut Vec<(Told, bool)>, member: u64) -> Option<&mut (Told, bool)> {
        if !kept.iter().any(|(t, _)| t.member == member) {
            kept.push((Told { member, rows: None, moved: None }, false));
        }
        kept.iter_mut().find(|(t, _)| t.member == member)
    }

    /// Notes that `member` told it read `rows` rows so far, or gave a
    /// morsel and told no count.
    pub(crate) fn noted(&self, member: u64, rows: Option<u64>) {
        let mut kept = lock_builtin(&self.0);
        if let Some((told, gave)) = Self::entry(&mut kept, member) {
            told.rows = told.rows.max(rows);
            *gave = true;
        }
    }

    /// Notes that the feed of `member` has taken in `bytes` bytes, the last
    /// `micros` microseconds after it began.
    pub(crate) fn moved(&self, member: u64, (micros, bytes): (u64, u64)) {
        let mut kept = lock_builtin(&self.0);
        if let Some((told, _)) = Self::entry(&mut kept, member) {
            told.moved = Some((micros, bytes));
        }
    }

    /// Each member and the most it told, none if it told no count, in the
    /// order first told.
    #[cfg(test)]
    pub(crate) fn read(&self) -> Vec<(u64, Option<u64>)> {
        self.told().into_iter().map(|t| (t.member, t.rows)).collect()
    }

    /// What each member that gave a morsel told and moved, in the order
    /// first heard of.
    pub(crate) fn told(&self) -> Vec<Told> {
        lock_builtin(&self.0).iter().filter(|(_, gave)| *gave).map(|(t, _)| *t).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [EXTENSION] RULES.md D2645. A member's count is kept as
    /// the most it told, a later and smaller one changing nothing, and each
    /// member apart, in the order first told. A member that told no count
    /// is kept as not known, never as none.
    #[test]
    fn a_member_count_keeps_the_most_told() {
        let members = Members::default();
        members.noted(1, Some(10));
        members.noted(2, Some(5));
        members.noted(1, Some(30));
        members.noted(1, Some(20));
        members.noted(3, None);
        members.noted(3, None);
        assert_eq!(members.read(), [(1, Some(30)), (2, Some(5)), (3, None)]);
    }

    /// Verifies: [EXTENSION] RULES.md D3575. What a member's feed moved is
    /// kept as told last, the time and bytes so far, beside its rows told.
    /// A member whose feed moved bytes before it gave a morsel is not shown
    /// until it gives one, and is then shown with all its feed moved. MC/DC
    /// of a member shown is a morsel given (shown) against bytes moved
    /// alone (not shown).
    #[test]
    fn a_member_keeps_what_its_feed_moved_last() {
        let members = Members::default();
        members.moved(4, (10, 100));
        members.noted(1, Some(7));
        assert_eq!(members.read(), [(1, Some(7))], "moved alone is not shown");
        members.moved(4, (25, 300));
        members.noted(4, Some(9));
        let told = members.told();
        assert_eq!(told, [
            Told { member: 4, rows: Some(9), moved: Some((25, 300)) },
            Told { member: 1, rows: Some(7), moved: None }
        ]);
    }
}
