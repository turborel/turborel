//! \[EXTENSION\] (RULES.md D3774) A scan of a table spanning the ranges of
//! its database, run by a transaction that keeps branches. Its own range
//! reads the rows it holds, as any scan does. If the scan's keys reach
//! past its own range's, the same scan is sent to each other range
//! holding a part of them (`span/pieces.rs`), and the rows of every range
//! are given in the order of the ranges' keys. A row's key leads with its
//! primary key, so a scan in the order of its primary key, or of none,
//! keeps its order so. The planner asks a scan of a spanning table that
//! reaches other ranges for no other order (`physical/access/read.rs`). A
//! row read with its id is given an id naming its branch and the row there
//! (`span/remote.rs`), so the statement may change it. A filter of such a
//! scan is sent whole with it when a fragment can carry it, so each range
//! judges its own rows (`sent_whole`), and the runtime filters told a
//! scan by batches go with its pieces (`batch/spanned.rs`).
//!
//! A probe of a prefix of the primary key reads only the keys that begin
//! with the prefix, so a point read of a key its own range holds is read
//! there alone, with no message (`reach.rs`).

use super::reach::probed_keys;
use super::scan::slotted;
use super::{Db, Opened, RowIter, failed};
use crate::error::{Code, Result, SqlError};
use crate::index::Probe;
use crate::physical::Plan;
use crate::span::got::named;
use crate::span::keys::table;
use crate::span::pieces::Read;
use crate::storage::Row;
use crate::txn::TxId;

/// The rows of `plan`, a SeqScan or IndexScan or a filter of one, run
/// with `local` on its own range, and on every other range its keys reach
/// if its table spans ranges, the filter judging the rows there.
pub(super) fn spanned(plan: Plan, db: &Db, tx: TxId, local: Opened) -> RowIter {
    match pieces(plan, (db, tx), &[]) {
        Ok((plan, None)) => local(plan, db, tx),
        Ok((plan, Some((reads, backward, own_low)))) => {
            let mine = local(plan, db, tx);
            let (before, after): (Vec<Read>, Vec<Read>) = reads.into_iter().partition(|r| r.low < own_low);
            let mut ordered: Vec<RowIter> = Vec::new();
            ordered.extend(before.into_iter().map(|r| rows_of(r.rows)));
            ordered.push(mine);
            ordered.extend(after.into_iter().map(|r| rows_of(r.rows)));
            if backward {
                ordered.reverse();
            }
            Box::new(ordered.into_iter().flatten())
        }
        Err(e) => failed(e),
    }
}

/// \[EXTENSION\] The rows the index scan `plan`, its probe placed, reads
/// on the ranges other than its own, if its keys reach them (RULES.md
/// D3774). A point read of a key of another range reads it so.
///
/// # Errors
///
/// As a branch's read.
pub(crate) fn elsewhere(plan: Plan, st: &std::sync::Arc<crate::db::State>, tx: TxId) -> Result<Vec<Row>> {
    let db = Db::of(st);
    Ok(others(plan, (&db, tx), &[])?.unwrap_or_default())
}

/// \[EXTENSION\] The rows the scan `plan` reads on the ranges other than
/// its own, in the order of their keys, judged there by the runtime
/// filters `told` holds, none if its keys reach none.
///
/// # Errors
///
/// As a branch's read.
pub(crate) fn others(plan: Plan, (db, tx): (&Db, TxId), told: &[u8]) -> Result<Option<Vec<Row>>> {
    let (_, found) = pieces(plan, (db, tx), told)?;
    Ok(found.map(|(reads, _, _)| reads.into_iter().flat_map(|r| r.rows).collect()))
}

/// \[EXTENSION\] Every row of `table`, of every column, read by `tx`
/// on every range holding any.
///
/// # Errors
///
/// As a scan's.
pub(crate) fn whole(db: &Db, tx: TxId, table: &crate::catalog::QualifiedName) -> Result<Vec<Row>> {
    let width = db.catalog.table(table).map_or(0, |t| t.columns.len());
    let plan = Plan::SeqScan {
        table: table.clone(),
        columns: (0..width).collect(),
        rows: 0,
        cost: 0.0_f64,
        order: Vec::new(),
        backward: false,
        most: None,
        located: false,
        watch: crate::physical::Watch::default(),
    };
    super::opened(plan, db, tx).collect()
}

/// An iterator of `rows`.
fn rows_of(rows: Vec<Row>) -> RowIter {
    Box::new(rows.into_iter().map(Ok))
}

/// What `spanned` reads besides its own range's rows: the plan, its probe
/// placed, and the other ranges' pieces, whether the scan goes backward
/// and its own range's least key. None if every key it reads is its own
/// range's, or its transaction keeps no branches.
type Pieces = (Plan, Option<(Vec<Read>, bool, Vec<u8>)>);

/// Whether the filter `plan` of a scan of a table reaching other ranges is
/// sent to them whole, each range judging its own rows, as a fragment
/// carries its condition. A filter a fragment cannot carry, of a subquery
/// say, judges here the rows its scan reads on every range.
pub(super) fn sent_whole(plan: &Plan, db: &Db) -> bool {
    let Plan::Filter { input, .. } = plan else { return false };
    let reaches = match &**input {
        Plan::SeqScan { table, .. } => super::reach::table_reaches(db, table),
        Plan::IndexScan { table, .. } => super::reach::table_reaches(db, table),
        _ => false,
    };
    reaches && crate::spread::fragment::encode(plan, db, &[]).is_some()
}

/// The scan `plan` is, or a filter's of a scan is.
fn scan_of(plan: &mut Plan) -> Option<&mut Plan> {
    match plan {
        Plan::SeqScan { .. } | Plan::IndexScan { .. } => Some(plan),
        Plan::Filter { input, .. } if matches!(**input, Plan::SeqScan { .. } | Plan::IndexScan { .. }) => Some(input),
        _ => None,
    }
}

/// `spanned`'s work, but its own range's scan, of `plan`, a scan or a
/// filter of one, sent whole, its rows judged there by the runtime
/// filters `told` holds.
fn pieces(mut plan: Plan, (db, tx): (&Db, TxId), told: &[u8]) -> Result<Pieces> {
    let ranging = db.jobs.ranging();
    let Some(scan) = scan_of(&mut plan) else { return Ok((plan, None)) };
    let (name, located_ids, backward) = match &*scan {
        Plan::SeqScan { table, located, backward, .. } => (table.clone(), *located, *backward),
        Plan::IndexScan { table, located, reverse, .. } => (table.clone(), *located, *reverse),
        _ => return Ok((plan, None)),
    };
    let Some(desc) = db.catalog.table(&name).filter(|d| d.span != 0) else { return Ok((plan, None)) };
    let Some(own) = ranging.bounds() else { return Ok((plan, None)) };
    let tag = desc.span;
    // A probe's `?` placed, so the pieces sent read the values it reads.
    if let Plan::IndexScan { probe, slots, .. } = scan
        && !slots.is_empty()
    {
        *probe = slotted(std::mem::replace(probe, Probe::All), slots, db)?;
        slots.clear();
    }
    let keys = match &*scan {
        Plan::IndexScan { index, probe, .. } => probed_keys(db, (desc, index), probe),
        _ => None,
    };
    let keys = keys.unwrap_or_else(|| table(tag));
    if own.keys.contains(&keys) {
        return Ok((plan, None));
    }
    let Some(txn) = ranging.keeper(tx) else { return Ok((plan, None)) };
    let fragment = crate::spread::fragment::encode(&plan, db, &[]).ok_or_else(|| {
        SqlError::new(
            Code::Unsupported,
            format!("[EXTENSION] RULES.md D3774: a read of {name} cannot be sent to the other ranges of its table"),
        )
    })?;
    let mut reads = txn.spanned(|spanned| match spanned {
        Some(spanned) => spanned.scanned(ranging, (tag, &keys), (&fragment, told)),
        None => Ok(Vec::new()),
    })??;
    if located_ids {
        for read in &mut reads {
            for row in &mut read.rows {
                named(row, read.branch)?;
            }
        }
    }
    Ok((plan, Some((reads, backward, own.keys.low.clone()))))
}
