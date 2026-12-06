//! \[DESIGN\] Rows as a table gives them: a row, its id, and rows read as
//! they are pulled.

use std::any::Any;
use std::sync::Arc;

use super::Batch;
use crate::disk::buffer::Stamp;
use crate::error::{Code, Result, SqlError};
use crate::txn::{NO_TRANSACTION, Timestamp, TxId};
use crate::value::{Decimal, Value};

/// \[DESIGN\] What keeps and logs a large object a table keeps
/// (`TableStorage::keep_lobs`). It is given the object's id, its body and
/// what keeps it.
pub type LobLog<'a> = &'a mut dyn FnMut(u64, &[u8], &mut dyn FnMut() -> Result<()>) -> Result<()>;

/// A row, one value per column, in column order.
pub type Row = Vec<Value>;

/// The values of `row` at the positions `columns`, in that order. `None` if a
/// position is past the end of the row.
pub fn project(row: &[Value], columns: &[usize]) -> Option<Row> {
    columns.iter().map(|&c| row.get(c).cloned()).collect()
}

/// Appends to `out` the values of `row` at the positions `columns`, in
/// that order, if there is a row. A position past its end gives NULL. It
/// returns whether there is a row. The default `TableStorage::get_listed`
/// gives a row read whole so.
pub(super) fn listed(row: Option<Row>, columns: &[usize], out: &mut Row) -> bool {
    let Some(row) = row else { return false };
    out.extend(columns.iter().map(|&c| row.get(c).cloned().unwrap_or(Value::Null)));
    true
}

/// \[DESIGN\] Row `id` of `storage` as `tx` sees it, read whole, with each
/// column of `set` given its value in `row` (RULES.md D916). An update that
/// holds the values it sets alone writes this row where the row is written
/// whole.
pub(super) fn whole_set<S: super::TableStorage + ?Sized>(storage: &S, tx: TxId, id: RowId, (row, set): (&Row, &[usize])) -> Result<Row> {
    let mut whole = storage.get(tx, id)?.ok_or_else(|| SqlError::new(Code::Api, format!("[DESIGN] no row {id}")))?;
    for &column in set {
        if let (Some(slot), Some(value)) = (whole.get_mut(column), row.get(column)) {
            slot.clone_from(value);
        }
    }
    Ok(whole)
}

/// The default `TableStorage::replace_set`. It is `replace` of `row` as it
/// is. With a `patch`, it is `replace` of the row read whole and given the
/// values `row` holds of the columns set (`Patch::whole`).
pub(super) fn replace_whole<S: super::TableStorage + ?Sized>(
    storage: &S,
    (tx, id): (TxId, RowId),
    row: Option<&Row>,
    patch: Option<super::Patch<'_>>,
) -> Result<Row> {
    let (Some(new), Some(mut patch)) = (row, patch) else { return storage.replace(tx, id, row) };
    storage.replace(tx, id, Some(&patch.whole(storage, tx, id, new)?))
}

/// \[DESIGN\] The row of `values`, of `len` values at most, made once per
/// row read or computed. It is sized once. A vector collected through
/// `Result` does not know its length, and grows from a few values by
/// doubling, each growth a copy and an allocation.
///
/// # Errors
///
/// The first of `values`' errors.
pub fn sized_row(len: usize, values: impl Iterator<Item = Result<Value>>) -> Result<Row> {
    let mut row = Vec::with_capacity(len);
    for value in values {
        row.push(value?);
    }
    Ok(row)
}

/// Identifies a row within its table, for as long as the table exists.
pub type RowId = u64;

/// \[DESIGN\] The name of the column a located scan appends to each row
/// it reads, which holds the row's id (`located`). No column of a table is
/// named so. It is a name of lower case letters, which no unquoted
/// identifier is (`<regular identifier>` [ISO/IEC 9075:1992 §5.2 SR10]).
/// No reference reaches it, so only the statement that asked for it reads
/// it, which is a MERGE.
pub const ROW_ID: &str = "row id";

/// \[DESIGN\] Row id `id` as the value a located scan gives it. It is an
/// exact number of scale 0, which holds every row id.
pub fn located(id: RowId) -> Value {
    Value::Exact(Decimal::new(i128::from(id), 0))
}

/// The row id `value` holds, as a located scan gave it (`located`). None if
/// it is null, as for a row an outer join gave no row of the located table.
///
/// # Errors
///
/// SQLCODE -910 if `value` is no row id.
pub fn row_id_of(value: &Value) -> Result<Option<RowId>> {
    if value.is_null() {
        return Ok(None);
    }
    let not_one = || SqlError::new(Code::Api, "[DESIGN] a located scan's row id is an exact number of scale 0");
    let Value::Exact(d) = value else { return Err(not_one()) };
    if d.scale != 0 {
        return Err(not_one());
    }
    RowId::try_from(d.units).map(Some).map_err(|_| not_one())
}

/// \[DESIGN\] What a table keeps from one read by row id to the next of one
/// scan (`TableStorage::get_near`), so rows side by side cost less to read.
/// Its fields are the built-in engine's; another leaves it as it is.
#[derive(Default)]
pub struct Near {
    /// The page and the tree's stamp of the last read (`tree/near.rs`).
    pub(crate) leaf: Option<(u64, u64)>,
    /// The reads in a row that its page did not answer.
    pub(crate) misses: u8,
    /// The place in that page of the entry the last read found, where the
    /// next read looks first, just after it (`tree/near.rs`).
    pub(crate) at: Option<usize>,
    /// The value read, kept so each read does not allocate one.
    pub(crate) bytes: Vec<u8>,
    /// A copy of the page of the last read, taken once it answered two
    /// reads in a row. Later reads of it take the copy while the stamp in
    /// `kept` holds (`tree/near.rs`).
    pub(crate) page: Vec<u8>,
    /// The page `page` copies, and its frame's stamp when it was copied.
    pub(crate) kept: Option<(u64, Stamp)>,
    /// The reading transaction, the table and its bookkeeping there, found
    /// by the last read (`rows/mvcc/open.rs`).
    pub(crate) open: Option<(TxId, usize, Arc<dyn Any + Send + Sync>)>,
    /// \[DESIGN\] Of a read that found no row, the commit of the deletion
    /// its newest version is, if it is one. Once no snapshot is before it,
    /// the row is gone for every reader, and so are its index entries
    /// (RULES.md D837). None for a row found, or for one not in the tree.
    pub(crate) gone: Option<Timestamp>,
}

impl Near {
    /// \[DESIGN\] (RULES.md D3716) The leaf its last read by row id ended in,
    /// the row's if the read found it in the tree, or none of an engine
    /// that keeps no leaves. An index entry written apart from its row's
    /// write takes it as its hint.
    pub(crate) fn leaf(&self) -> Option<u64> {
        self.leaf.map(|(leaf, _)| leaf)
    }
}

/// \[DESIGN\] Rows a table gives, with their ids, read as they are pulled.
/// The iterator owns what it reads, so it can be kept between calls, and
/// moved to another thread with the cursor reading it.
pub type Rows = Box<dyn Iterator<Item = Result<(RowId, Row)>> + Send>;

/// \[DESIGN\] Counts of a table's rows, which sum to how many there are
/// (`TableStorage::count`), read as they are pulled.
pub type Counts = Box<dyn Iterator<Item = Result<u64>> + Send>;

/// \[DESIGN\] (RULES.md D1181, D4020) A part of a table's rows as
/// `TableStorage::summarized` gives it. It is either rows whole or a batch
/// of rows of the columns asked for. Of rows whole, only how many there are
/// is given, and of each column asked for its nulls, its least and
/// greatest values that are not null, as the column's type compares them,
/// and their sum.
pub enum Piece {
    /// Rows given whole.
    Whole {
        /// How many there are.
        rows: u64,
        /// Of each column asked for, what it is of them.
        columns: Vec<Summarized>,
    },
    /// Rows given as a batch.
    Batch(Batch),
}

/// \[DESIGN\] (RULES.md D1181, D4020) Of a column of rows given whole
/// (`Piece::Whole`), what is known of its values with none of them read.
#[derive(Debug, Clone, PartialEq)]
pub struct Summarized {
    /// How many are null.
    pub nulls: u64,
    /// The least and greatest that are not null, if any is not.
    pub bounds: Option<(Value, Value)>,
    /// The sum of those not null, exact as SUM adds them, if each is an
    /// exact number and the storage knows it. Of a column whose values are
    /// all null it is a zero, of any scale.
    pub sum: Option<Decimal>,
}

/// \[DESIGN\] The parts of a table's rows `TableStorage::summarized` gives,
/// read as they are pulled.
pub type Pieces = Box<dyn Iterator<Item = Result<Piece>> + Send>;

/// Makes row `id` of `table` hold `row`, or be absent, through `get`,
/// `update`, `restore` and `delete` outside any transaction, as the
/// default `TableStorage::apply` does.
///
/// # Errors
///
/// As those.
pub(super) fn applied<T: super::TableStorage + ?Sized>(table: &T, id: RowId, row: Option<Row>) -> Result<()> {
    match (row, table.get(NO_TRANSACTION, id)?.is_some()) {
        (Some(row), true) => table.update(NO_TRANSACTION, id, row),
        (Some(row), false) => table.restore(NO_TRANSACTION, id, row),
        (None, true) => table.delete(NO_TRANSACTION, id),
        (None, false) => Ok(()),
    }
}

/// \[DESIGN\] The order an ordered scan gives its rows in
/// (`TableStorage::scan_ordered`). It holds the columns sorted by, by their
/// places, whether backward, and the most of its first rows asked for, if
/// FETCH FIRST asks only those.
pub type ScanOrder<'a> = (&'a [usize], bool, Option<usize>);

/// \[DESIGN\] The bytes a table takes (`TableStorage::sizes`, RULES.md
/// D522), and what each of its columns takes, of each way its values are
/// kept (RULES.md D1165). The bytes are counted. If `estimated`, those of
/// some rows are their number times their mean width.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TableSizes {
    /// The bytes.
    pub bytes: u64,
    /// Whether some of them are estimated.
    pub estimated: bool,
    /// Of each column, by its place, and each way it is kept, what it takes.
    pub columns: Vec<ColumnSizes>,
}

/// \[DESIGN\] What a column takes, of one way its values are kept. A way is
/// the chunks of one encoding of a column store's groups, or its values in
/// the rows of a tree (INFORMATION_SCHEMA.COLUMN_STORAGE, RULES.md D1165).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnSizes {
    /// The column's place.
    pub column: usize,
    /// The encoding of its chunks, as each chunk's first byte names it, or
    /// `ROW` of its values in a tree's rows. None for a kind of chunk no name covers.
    pub encoding: Option<&'static str>,
    /// Its chunks. None of a tree's rows.
    pub chunks: Option<u64>,
    /// The rows they hold.
    pub rows: u64,
    /// Their bytes, encoded. None of a tree's rows, kept whole, or if not
    /// known.
    pub bytes: Option<u64>,
    /// The bytes of the pages its chunks take. A chunk on a page of its own
    /// counts the page, and one sharing its page counts its own bytes. None
    /// of a tree's rows.
    pub page_bytes: Option<u64>,
}

/// \[EXTENSION\] What a table's engine counted of its work since its
/// storage was opened or made (`TableStorage::activity`, TABLE_ACTIVITY).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EngineCounts {
    /// Of its frozen groups, if it keeps its rows so (RULES.md D2682).
    pub groups: Option<GroupCounts>,
    /// Of its reads of rows by the hints of index entries, if it reads by
    /// them (RULES.md D3718).
    pub hints: Option<HintCounts>,
}

/// \[DESIGN\] (RULES.md D500, D3718) What a table's reads of rows through
/// index entries made of the entries' hints, the leaf each names. Only a
/// read that tried its hint counts, so one answered by the leaf its scan
/// read last counts in none.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HintCounts {
    /// The reads the hint answered, the leaf it names or one right of it.
    pub found: u64,
    /// Of those, the reads a leaf right of the one named answered, the row
    /// moved right by a split since the entry was written.
    pub moved: u64,
    /// The reads whose hint could not answer, which descended.
    pub missed: u64,
    /// The reads through an entry with no hint, which descended.
    pub absent: u64,
}

/// \[EXTENSION\] What a column store's scans and freezes did of its frozen
/// groups since its storage was opened or made (`EngineCounts`,
/// TABLE_ACTIVITY, RULES.md D2682).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GroupCounts {
    /// The groups its scans took up and read.
    pub groups_read: u64,
    /// The groups its scans passed over unread, their summaries matching
    /// no condition of the scan.
    pub groups_skipped: u64,
    /// The rows its freezes moved from its tree into groups.
    pub rows_frozen: u64,
}

// Unit tests of a row read whole given as its listed columns (RULES.md
// R-TEST-1).
#[cfg(test)]
mod tests {
    use super::{listed, located};
    use crate::value::Value;

    /// Verifies: [DESIGN] RULES.md D862, the default
    /// `TableStorage::get_listed`. Of a row read whole, the values at the
    /// positions listed are appended in the order listed. One listed twice
    /// is given twice, and one past the row's end is NULL. Of no row,
    /// nothing is appended, and it says so.
    #[test]
    fn a_row_read_whole_gives_its_listed_columns_in_their_order() {
        let mut out = vec![located(9)];
        assert!(listed(Some(vec![located(0), located(1), located(2)]), &[2, 0, 2, 7], &mut out));
        let shown: Vec<String> = out.iter().map(ToString::to_string).collect();
        assert_eq!(shown, ["9", "2", "0", "2", &Value::Null.to_string()]);
        assert!(!listed(None, &[0], &mut out));
        assert_eq!(out.len(), 5);
    }
}
