//! \[EXTENSION\] A storage's side of a load (RULES.md D533). A column store
//! table that holds no row not yet frozen as a load begins, under its lock
//! held alone, takes the load's batches straight as frozen groups. Only the
//! loading transaction sees them until it commits. Each snapshot taken after
//! sees them too.

use crate::error::Result;
use crate::memory::Reservation;
use crate::storage::lanes::Records;
use crate::storage::{Row, RowId};
use crate::txn::{Timestamp, TxId};

/// \[DESIGN\] A group a load wrote (RULES.md D1146). It holds its rows' ids,
/// in order, and the extent it was written as, if it went to a segment. The
/// extent goes in its log record, which is then the load's record of its
/// rows.
pub struct Loaded {
    /// Its rows' ids, in order.
    pub ids: Vec<RowId>,
    /// Its extent, as its segment holds it.
    pub extent: Option<Vec<u8>>,
    /// The charge of the extent to the memory budget, held until it is
    /// logged (RULES.md D1149).
    pub held: Option<Reservation>,
}

/// What a storage that writes a load's rows straight as groups does.
pub trait Loading {
    /// Begins writing the rows `tx` loads straight as groups, if it may.
    /// It returns how many rows a group takes, or none if it may not. `qualifies` says
    /// whether its table qualifies for extents (no index, constraint but
    /// NOT NULL, trigger or large object), so a load of no place asked
    /// goes to groups by default (RULES.md D1147).
    ///
    /// # Errors
    ///
    /// Reading its tree fails.
    fn begin_load(&self, tx: TxId, qualifies: bool) -> Result<Option<usize>>;

    /// Writes `rows`, of `tx`, as a group seen by `tx` alone until it
    /// commits, and undone as its other changes are. It returns their ids,
    /// in order, and its extent if it went to a segment, as it may if
    /// `whole`. It returns none if its load no longer goes straight to
    /// groups, because a row of it went to the tree.
    ///
    /// # Errors
    ///
    /// Writing the group fails.
    fn insert_group(&self, tx: TxId, rows: &[Row], whole: bool) -> Result<Option<Loaded>>;

    /// As `insert_group`, of rows given by column (RULES.md D1148). Each
    /// column of the table, in order, gives its values as their type writes
    /// them in a record. It also returns none if it takes no group so.
    ///
    /// # Errors
    ///
    /// Writing the group fails.
    fn insert_records(&self, tx: TxId, columns: &[Records], whole: bool) -> Result<Option<Loaded>> {
        let _ = (tx, columns, whole);
        Ok(None)
    }

    /// Redoes the group of a committed load whose log record holds
    /// `extent`, of rows from `first`, unless a group of its range is there
    /// (RULES.md D1146).
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if the extent is not whole. Writing it may fail too.
    fn redo_group(&self, first: RowId, extent: &[u8]) -> Result<()>;

    /// \[DESIGN\] As `redo_group`, in a following database's replay, of a
    /// load committed at `at` (RULES.md D1502). An engine keeping history
    /// stamps the group so no snapshot before `at` reads its rows. The
    /// default is `redo_group`.
    ///
    /// # Errors
    ///
    /// As `redo_group`.
    fn redo_group_at(&self, first: RowId, extent: &[u8], _at: Timestamp) -> Result<()> {
        self.redo_group(first, extent)
    }

    /// \[DESIGN\] The rows of the group a load's log record holds as
    /// `extent`, each with its id, decoded. Recovery takes their index
    /// entries back by them (RULES.md D1235).
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if the extent is not whole.
    fn extent_rows(&self, extent: &[u8]) -> Result<Vec<(RowId, Row)>>;

    /// Ends the load of `tx`, if one is under way. Rows it inserts from
    /// now on go to the tree.
    fn end_load(&self, tx: TxId);

    /// Ends recovery's part in loads. A crash may have left a transaction's
    /// groups open as the table was last stored. They are dropped if
    /// `redone` says recovery redid or undid its rows, and kept as
    /// committed otherwise.
    ///
    /// # Errors
    ///
    /// Freeing a group or storing the directory fails.
    fn recovered_loads(&self, redone: &dyn Fn(TxId) -> bool) -> Result<()>;
}
