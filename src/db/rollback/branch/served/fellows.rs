//! \[EXTENSION\] (RULES.md D4250, D4251) What a branch served here tells
//! its range of its fellows: the ranges its PREPARE named, kept with it
//! so it can ask them while its anchor cannot be reached, and its end
//! before it prepared, so a fellow asking after is answered from it
//! (`txn/branches/fellows.rs`).

use crate::db::Session;
use crate::error::Result;

impl Session {
    /// Notes `ranges`, the transaction's ranges but the anchor that the
    /// PREPARE of the branch `name` named, as its fellows.
    pub(super) fn branch_fellows(&self, name: &[u8], ranges: Vec<u64>) -> Result<()> {
        self.db.snapshot()?.tx.branches.fellows(name, ranges, false);
        Ok(())
    }

    /// Ends the branch `name` before it prepared, `committed` in one phase
    /// as the only branch of its transaction, or rolled back, and notes it
    /// so.
    ///
    /// # Errors
    ///
    /// As `commit`'s or `rollback`'s.
    pub(super) fn branch_ended(&self, name: &[u8], committed: bool) -> Result<()> {
        if committed {
            self.commit()?;
            self.db.snapshot()?.tx.branches.prepared_now(name);
        } else {
            self.rollback()?;
            self.db.snapshot()?.tx.branches.not_prepared(name);
        }
        Ok(())
    }
}
