//! \[EXTENSION\] Positions of a group's log that hold no record of the
//! database's (RULES.md D4285). A group may keep records of its own in the
//! log beside the database's, as the log service keeps a writer's claim
//! and a page node's floor, each at a position of the log. A database
//! following the log is given the database's records alone, so the last
//! it replays may be short of the last position its group committed. Its
//! node, having read the log through that position and found no record
//! past those replayed, tells it so (`Database::replayed_through`), and
//! the position applied (RULES.md D1504) moves on to it. A member asked a
//! part at a snapshot whose position is such a record then reads it, as
//! it has applied every commit before it.

use std::sync::Arc;

use super::super::Database;
use crate::error::Result;
use crate::log::Lsn;
use crate::sync::lock_builtin;
use crate::txn::Held;

impl Database {
    /// \[EXTENSION\] Its log holds no record of its own past those it
    /// replayed through `at`, as a read of its group's log through `at`
    /// found none, so it has replayed through `at` (RULES.md D4285). A
    /// database not following a log, or stopped before a restore's mark,
    /// past which it takes nothing (RULES.md D3751), stays where it is.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed, or if it is called from
    /// within a replay or a checkpoint of what it follows, whose turn it
    /// waits for.
    pub fn replayed_through(&self, at: Lsn) -> Result<()> {
        let tx = Arc::clone(&self.snapshot()?.tx);
        let marked = lock_builtin(&tx.following).marked;
        if !passes(tx.held(), marked) {
            return Ok(());
        }
        // Taking turns with a replay and a checkpoint of what it follows.
        let turn = tx.replaying.take("a replay")?;
        tx.settle_covered(at);
        drop(turn);
        Ok(())
    }
}

/// Whether a database held as `held`, its replay stopped before the mark
/// `marked` if any, moves through positions that hold no record of its
/// own. It does while it follows and has not stopped before a mark.
fn passes(held: Option<Held>, marked: Option<Lsn>) -> bool {
    matches!(held, Some(Held::Following)) && marked.is_none()
}

// Unit tests of whether a database moves through a group's own records
// (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [EXTENSION] RULES.md D4285, R-TEST-8. A database moves
    /// through positions holding none of its records while it follows
    /// with no mark (pairs 1 and 2, 1 and 3), not while it serves or is
    /// deposed, and not once it stopped before a restore's mark.
    #[test]
    fn a_database_following_with_no_mark_moves_through_its_groups_own_records() {
        assert!(passes(Some(Held::Following), None), "1");
        assert!(!passes(None, None), "2 serving");
        assert!(!passes(Some(Held::Following), Some(Lsn(9))), "3");
        assert!(!passes(Some(Held::Deposed), None), "deposed");
    }
}
