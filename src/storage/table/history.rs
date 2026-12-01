//! \[DESIGN\] What an engine keeping history does in a following database's
//! replay (RULES.md D1502). Such an engine writes each change committed at
//! a timestamp as a version stamped with it, and keeps the version it
//! replaces until no snapshot reads it, so a reader on the follower sees
//! the rows of its snapshot while the replay goes on. An engine that keeps
//! no history names none (`TableStorage::history`), and the replay writes
//! over its rows (`TableStorage::apply`).

use crate::error::Result;
use crate::storage::{Row, RowId};
use crate::txn::Timestamp;

/// \[DESIGN\] The history an engine keeps of its table's rows for a
/// following database's readers (RULES.md D1502).
pub trait History {
    /// As `TableStorage::apply`, of a change committed at `at`. It writes
    /// a version stamped `at` and keeps the one it replaces until no
    /// snapshot reads it.
    ///
    /// # Errors
    ///
    /// The engine's, if it cannot store or remove the row.
    fn apply_at(&self, id: RowId, row: Option<Row>, at: Timestamp) -> Result<()>;
}
