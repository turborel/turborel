//! \[DESIGN\] The row changes recovery reads from the log (RULES.md D25,
//! D38). They are kept in a list that spills (`spill/list.rs`), so recovery
//! holds a work area's bytes of them however long the log it reads. They
//! are undone newest first, then redone oldest first, the entries of
//! their images taken back from the indexes as each is redone. The rows
//! they touched are kept in a list of their own, which spills as well, and
//! it alone is read again to mend the indexes (`recovery/mend.rs`).
//!
//! ```text
//! change: position u64 | transaction u64 | table | generation u32 |
//!         row id u64 | before (0, or 1 and a row) | after (likewise) |
//!         group (0, or 1, its last row id u64 and its extent as bytes)
//! touched: table | first row id u64 | last row id u64
//! ```

use crate::bytes::{Put, Reader};
use crate::catalog::QualifiedName;
use crate::error::Result;
use crate::log::Lsn;
use crate::spill::{ListItem, SpillList, row_bytes};
use crate::storage::{Row, RowId};
use crate::txn::TxId;
use crate::value::codec::{put_row, row};
use crate::value::types::TypeRegistry;

/// A row change read from the log.
pub(in crate::db) struct RowChange {
    pub(super) lsn: Lsn,
    pub(super) tx: TxId,
    pub(super) table: QualifiedName,
    /// The generation of the table's storage it was made in.
    pub(super) generation: u32,
    pub(super) row: RowId,
    pub(super) before: Option<Row>,
    pub(super) after: Option<Row>,
    /// \[EXTENSION\] Of a load's group, from row `row`, its last row id and
    /// its extent (RULES.md D1146).
    pub(super) group: Option<(RowId, Vec<u8>)>,
}

/// The row changes recovery read, undone and redone.
pub(super) type Changes = SpillList<RowChange>;

/// The rows of table `table` from `first` through `last` a change touched,
/// one row's or a load's group's.
pub(in crate::db) struct TouchedRows {
    pub(super) table: QualifiedName,
    pub(super) first: RowId,
    pub(super) last: RowId,
}

/// The rows recovery touched. They show where an index reopened from a
/// checkpoint may be wrong (`State::mend_indexes`).
pub(in crate::db) type Touched = SpillList<TouchedRows>;

impl ListItem for TouchedRows {
    fn bytes(&self) -> usize {
        size_of::<TouchedRows>().saturating_add(self.table.auth.len()).saturating_add(self.table.ident.len())
    }
}

/// `touched` as a record.
pub(super) fn encode_touched(touched: &TouchedRows) -> Vec<u8> {
    let mut out = Vec::new();
    out.put_str(&touched.table.auth);
    out.put_str(&touched.table.ident);
    out.put_u64(touched.first);
    out.put_u64(touched.last);
    out
}

/// The rows of a record `encode_touched` made.
pub(super) fn decode_touched(record: &[u8]) -> Result<TouchedRows> {
    let mut r = Reader::new(record, "recovered rows touched");
    let table = QualifiedName { auth: r.str()?, ident: r.str()? };
    let (first, last) = (r.u64()?, r.u64()?);
    r.finish()?;
    Ok(TouchedRows { table, first, last })
}

impl ListItem for RowChange {
    fn bytes(&self) -> usize {
        let images = self.before.iter().chain(&self.after).map(row_bytes).sum::<usize>();
        let extent = self.group.as_ref().map_or(0, |(_, e)| e.len());
        size_of::<RowChange>().saturating_add(images).saturating_add(extent)
    }
}

/// `change` as a record.
pub(super) fn encode_change(change: &RowChange) -> Vec<u8> {
    let mut out = Vec::new();
    out.put_u64(change.lsn.0);
    out.put_u64(change.tx);
    out.put_str(&change.table.auth);
    out.put_str(&change.table.ident);
    out.put_u32(change.generation);
    out.put_u64(change.row);
    for image in [&change.before, &change.after] {
        match image {
            Some(values) => {
                out.put_u8(1);
                put_row(&mut out, values);
            }
            None => out.put_u8(0),
        }
    }
    match &change.group {
        Some((last, extent)) => {
            out.put_u8(1);
            out.put_u64(*last);
            out.put_bytes(extent);
        }
        None => out.put_u8(0),
    }
    out
}

/// The change of a record `encode_change` made. Values of types beyond the
/// standard ones are found among `types`.
pub(super) fn decode_change(record: &[u8], types: &TypeRegistry) -> Result<RowChange> {
    let mut r = Reader::new(record, "recovered row change").with_types(types);
    let (lsn, tx) = (Lsn(r.u64()?), r.u64()?);
    let table = QualifiedName { auth: r.str()?, ident: r.str()? };
    let (generation, id) = (r.u32()?, r.u64()?);
    let mut image = || -> Result<Option<Row>> { if r.u8()? == 1 { row(&mut r).map(Some) } else { Ok(None) } };
    let (before, after) = (image()?, image()?);
    let group = if r.u8()? == 1 { Some((r.u64()?, r.bytes()?.to_vec())) } else { None };
    r.finish()?;
    Ok(RowChange { lsn, tx, table, generation, row: id, before, after, group })
}
