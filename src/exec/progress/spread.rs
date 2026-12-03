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

use std::sync::Mutex;

use crate::sync::lock_builtin;

/// \[EXTENSION\] What each member told of one node, as the module says.
#[derive(Debug, Default)]
pub struct Members(Mutex<Vec<(u64, Option<u64>)>>);

impl Members {
    /// Notes that `member` told it read `rows` rows so far, or gave a
    /// morsel and told no count.
    pub(crate) fn noted(&self, member: u64, rows: Option<u64>) {
        let mut kept = lock_builtin(&self.0);
        match kept.iter_mut().find(|(m, _)| *m == member) {
            Some((_, had)) => *had = (*had).max(rows),
            None => kept.push((member, rows)),
        }
    }

    /// Each member and the most it told, none if it told no count, in the
    /// order first told.
    pub(crate) fn read(&self) -> Vec<(u64, Option<u64>)> {
        lock_builtin(&self.0).clone()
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
}
