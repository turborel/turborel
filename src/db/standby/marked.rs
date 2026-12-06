//! \[EXTENSION\] The mark of a cluster's range restored in place (RULES.md
//! D3751). The range's page node appends it to the range's log once the
//! restore is decided, after a claim of its own by the order of the
//! compute node, which fenced itself, and the restored range's own records
//! after it. What came before it is
//! the range as it was, and what follows is the restored range's, which
//! begins from the page node's new checkpoint. So a database following the
//! log stops before the mark and takes nothing at or past it, and its node,
//! told so (`Database::restore_mark`), opens it again from that checkpoint
//! (`standby/moved.rs`).

use super::super::Database;
use crate::error::Result;
use crate::log::Lsn;
use crate::log::record::marks::restored_branch;
use crate::sync::lock_builtin;

/// Whether a replay stops before the record `bytes` at `at`: it is a
/// restore's mark, or past the mark `marked` an earlier replay stopped
/// before.
pub(super) fn stops(at: Lsn, bytes: &[u8], marked: Option<Lsn>) -> bool {
    marked.is_some_and(|m| at >= m) || restored_branch(bytes).is_some()
}

impl Database {
    /// \[EXTENSION\] The position of the mark of a range restored in place
    /// that its replay stopped before, if one did, so its node opens it
    /// again from the restored range's checkpoint (RULES.md D3751).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn restore_mark(&self) -> Result<Option<Lsn>> {
        Ok(lock_builtin(&self.snapshot()?.tx.following).marked)
    }
}

// Unit tests of where a replay stops (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;
    use crate::log::record::marks::restored_mark;

    /// Verifies: [EXTENSION] RULES.md D3751, R-TEST-8. A replay stops
    /// before a restore's mark (pairs 1 and 2) and before any record at or
    /// past a mark it stopped before (2 and 3, 3 and 4), and nowhere else.
    #[test]
    fn a_replay_stops_before_a_mark_and_past_it() {
        let other = crate::log::record::Record { tx: 1, change: crate::log::record::Change::Abort { at: 0 } }.encode();
        assert!(stops(Lsn(9), &restored_mark(5, 0), None), "1");
        assert!(!stops(Lsn(9), &other, None), "2");
        assert!(stops(Lsn(9), &other, Some(Lsn(9))), "3");
        assert!(!stops(Lsn(8), &other, Some(Lsn(9))), "4");
    }
}
