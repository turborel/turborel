//! \[EXTENSION\] The ids of rows of other ranges (RULES.md D3775). A
//! statement finds and changes rows by their ids, as its table's storage
//! gives them. A row of another range is given an id of its own, which
//! names the branch that reaches it and the row on that branch, so the
//! statement changes it as it would a row of its own range and the
//! change goes to the branch.
//!
//! ```text
//! bit 63:      1, a row of another range
//! bits 55-62:  the branch, in the order the transaction opened them
//! bits 0-54:   the row on the branch: bit 54 set, the count of rows the
//!              branch was sent to insert before it; else its own row id
//! ```
//!
//! A row a branch inserts is named by the coordinator as it sends it, so
//! a statement need not wait for the branch to learn its id, and the
//! branch keeps which of its rows each such name is. A row a branch reads
//! is named by its own id, which is below 2 to the 54th.

use crate::error::{Code, Result, SqlError};
use crate::storage::RowId;

/// The bit of a row of another range.
const REMOTE: u64 = 1 << 63;
/// The bits below the branch's.
const BRANCH_SHIFT: u32 = 55;
/// The bit of a row named as it was sent to be inserted.
pub const INSERTED: u64 = 1 << 54;
/// The bits of a row on its branch.
const ROW: u64 = (1 << BRANCH_SHIFT) - 1;
/// \[EXTENSION\] The most branches whose rows a transaction names.
pub const BRANCHES: u64 = 256;

/// \[EXTENSION\] Whether `id` is a row of another range.
pub const fn is_remote(id: RowId) -> bool {
    id & REMOTE != 0
}

/// \[EXTENSION\] The id of the row `row` of the branch opened `branch`th.
///
/// # Errors
///
/// SQLCODE -910 if the transaction opened more branches than
/// `BRANCHES`, or if `row` is past what an id holds.
pub fn remote(branch: usize, row: u64) -> Result<RowId> {
    let branch = u64::try_from(branch).ok().filter(|b| *b < BRANCHES);
    let Some(branch) = branch.filter(|_| row <= ROW) else {
        return Err(SqlError::new(
            Code::Api,
            format!("[EXTENSION] RULES.md D3775: a transaction names the rows of {BRANCHES} branches at most, each below 2^55"),
        ));
    };
    Ok(REMOTE | branch << BRANCH_SHIFT | row)
}

/// \[EXTENSION\] The branch and the row on it of the remote id `id`.
pub fn parts(id: RowId) -> (usize, u64) {
    let branch = usize::try_from((id & !REMOTE) >> BRANCH_SHIFT).unwrap_or(usize::MAX);
    (branch, id & ROW)
}
