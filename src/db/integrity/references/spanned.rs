//! \[EXTENSION\] (RULES.md D3785) The rows a constraint's check reads of a
//! table spanning the ranges of its database. The node running the
//! statement reads its own range's rows as any check does
//! (`integrity/references.rs`), and asks every other range holding keys
//! the check reads for its rows by a match (`span/wire.rs`), sent through
//! the transaction's branches and cut into pieces by the map as a scan is
//! (`span/pieces.rs`). A search whose values fix the primary key reads
//! the one key they name, on the one range holding it, so a child's check
//! of its parent costs a message only when the parent lies elsewhere. A
//! search by other columns, a parent's search for its children, reads
//! every range holding the table's keys, every range asked at once.
//!
//! A branch reads a match with its reads checked at commit, whatever its
//! isolation level, as the node checks its own [ISO/IEC 9075:1992 §4.28],
//! so a check over ranges is serializable at every level as one within a
//! range is. A match needs no privilege of the branch's user, as a check
//! reads rows its user may not read. A row of another range is named by
//! an id naming its branch (`span/remote.rs`), so a referential action
//! changes it where it lies.

use super::Visit;
use crate::catalog::{QualifiedName, TableDesc};
use crate::db::State;
use crate::error::Result;
use crate::span::got::named;
use crate::span::keys::{Interval, Keyed, table};
use crate::span::wire::{Matched, Message};
use crate::storage::{Row, RowId, row_id_of};
use crate::txn::Txn;
use crate::value::Value;

/// Which rows a search keeps.
type Keep<'a> = &'a dyn Fn(&Row) -> bool;

impl State {
    /// \[EXTENSION\] The rows of `table` other ranges hold whose `columns`
    /// equal `values`, every row of the table there if `columns` is empty,
    /// each with the id naming it on its branch. None if the table spans no
    /// ranges, its keys asked are all its own range's, or `tx` keeps no
    /// branches, as a branch's own transaction does not.
    ///
    /// # Errors
    ///
    /// The error a branch answers with. SQLCODE -919 if a link is lost.
    pub(super) fn rows_elsewhere(
        &self,
        tx: &Txn,
        table: &QualifiedName,
        (columns, values): (&[usize], &[Value]),
    ) -> Result<Vec<(RowId, Row)>> {
        let ranging = self.jobs.ranging();
        let Some(own) = ranging.bounds() else { return Ok(Vec::new()) };
        let Some(desc) = self.catalog.table(table).filter(|d| d.span != 0) else { return Ok(Vec::new()) };
        let keys = searched(desc, (columns, values))?;
        if own.keys.contains(&keys) || tx.spanned(|s| s.is_none())? {
            return Ok(Vec::new());
        }
        let ask = |piece: &Interval| {
            let asked = Matched { table: table.clone(), keys: piece.clone(), columns: columns.to_vec(), values: values.to_vec() };
            Message::Match(asked).encode()
        };
        let reads = tx.spanned(|spanned| spanned.as_mut().map(|s| s.pieced(ranging, &keys, &ask)).transpose())??.unwrap_or_default();
        let mut out = Vec::new();
        for read in reads {
            for mut row in read.rows {
                named(&mut row, read.branch)?;
                let id = row.pop().as_ref().map(row_id_of).transpose()?.flatten();
                out.extend(id.map(|id| (id, row)));
            }
        }
        Ok(out)
    }

    /// \[EXTENSION\] Calls `each` with the rows of `table` other ranges
    /// hold whose `columns` equal `values`, or that `keep` keeps of every
    /// row there if `columns` is empty, until it breaks (`rows_elsewhere`).
    ///
    /// # Errors
    ///
    /// As `rows_elsewhere`, and `each`'s.
    pub(super) fn each_elsewhere(
        &self,
        tx: &Txn,
        table: &QualifiedName,
        (columns, values, keep): (&[usize], &[Value], Keep<'_>),
        each: Visit<'_>,
    ) -> Result<()> {
        for (id, row) in self.rows_elsewhere(tx, table, (columns, values))? {
            if keep(&row) && each(id, row)?.is_break() {
                break;
            }
        }
        Ok(())
    }

    /// \[EXTENSION\] Calls `each` with the rows of `table` of this range
    /// alone whose `columns` equal `values`, or every row if `columns` is
    /// empty, until it breaks, as a branch reads a match asked of it.
    ///
    /// # Errors
    ///
    /// As the reads', and `each`'s.
    pub(in crate::db) fn each_row_matching(
        &self,
        tx: &Txn,
        table: &QualifiedName,
        (columns, values): (&[usize], &[Value]),
        each: Visit<'_>,
    ) -> Result<()> {
        if columns.is_empty() {
            self.each_row_where(tx, table, &|_| true, each)
        } else {
            self.each_row_with(tx, table, (columns, values), each)
        }
    }
}

/// The keys of `desc` a search of `columns` equal to `values` reads: the
/// one key of the primary key they fix, if they fix it, else the table's.
fn searched(desc: &TableDesc, (columns, values): (&[usize], &[Value])) -> Result<Interval> {
    let Some(keyed) = Keyed::of(desc) else { return Ok(table(desc.span)) };
    let fixed: Option<Row> =
        keyed.columns().iter().map(|c| columns.iter().position(|x| x == c).and_then(|at| values.get(at)).cloned()).collect();
    match fixed.filter(|primary| !primary.is_empty() && !primary.iter().any(Value::is_null)) {
        Some(primary) => {
            let low = keyed.key_of(&primary)?;
            let mut high = low.clone();
            high.push(0);
            Ok(Interval { low, high: Some(high) })
        }
        None => Ok(table(desc.span)),
    }
}
