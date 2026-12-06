//! \[EXTENSION\] (RULES.md D3774) A scan of a table spanning the ranges of
//! its database, run by a transaction that keeps branches. Its own range
//! reads the rows it holds, as any scan does. If the scan's keys reach
//! past its own range's, the same scan is sent to each other range
//! holding a part of them (`span/pieces.rs`), and the rows of every range
//! are given in the order of the ranges' keys. A row's key leads with its
//! primary key, so a scan in the order of its primary key, or of none,
//! keeps its order so. The planner asks a scan of a spanning table for no
//! other order (`physical/access/read.rs`). A row read with its id is
//! given an id naming its branch and the row there (`span/remote.rs`), so
//! the statement may change it.
//!
//! A probe of a prefix of the primary key reads only the keys that begin
//! with the prefix, so a point read of a key its own range holds is read
//! there alone, with no message.

use super::scan::slotted;
use super::{Db, Opened, RowIter, failed};
use crate::error::{Code, Result, SqlError};
use crate::index::Probe;
use crate::physical::Plan;
use crate::span::keys::{Interval, table, table_start};
use crate::span::pieces::Read;
use crate::span::remote::{INSERTED, remote};
use crate::storage::{Row, located, row_id_of};
use crate::txn::TxId;

/// The rows of the scan `plan`, a SeqScan or IndexScan, run with `local`
/// on its own range, and on every other range its keys reach if its table
/// spans ranges.
pub(super) fn spanned(plan: Plan, db: &Db, tx: TxId, local: Opened) -> RowIter {
    match pieces(plan, db, tx) {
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

/// An iterator of `rows`.
fn rows_of(rows: Vec<Row>) -> RowIter {
    Box::new(rows.into_iter().map(Ok))
}

/// What `spanned` reads besides its own range's rows: the plan, its probe
/// placed, and the other ranges' pieces, whether the scan goes backward
/// and its own range's least key. None if every key it reads is its own
/// range's, or its transaction keeps no branches.
type Pieces = (Plan, Option<(Vec<Read>, bool, Vec<u8>)>);

/// `spanned`'s work, but its own range's scan.
fn pieces(mut plan: Plan, db: &Db, tx: TxId) -> Result<Pieces> {
    let ranging = db.jobs.ranging();
    let (name, located_ids, backward) = match &plan {
        Plan::SeqScan { table, located, backward, .. } => (table.clone(), *located, *backward),
        Plan::IndexScan { table, located, reverse, .. } => (table.clone(), *located, *reverse),
        _ => return Ok((plan, None)),
    };
    let Some(desc) = db.catalog.table(&name).filter(|d| d.span != 0) else { return Ok((plan, None)) };
    let Some(own) = ranging.bounds() else { return Ok((plan, None)) };
    let tag = desc.span;
    // A probe's `?` placed, so the pieces sent read the values it reads.
    if let Plan::IndexScan { probe, slots, .. } = &mut plan
        && !slots.is_empty()
    {
        *probe = slotted(std::mem::replace(probe, Probe::All), slots, db)?;
        slots.clear();
    }
    let keys = keys_of(&plan, (db, desc)).unwrap_or_else(|| table(tag));
    if own.keys.meet(&keys) == keys {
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
        Some(spanned) => spanned.scanned(ranging, (tag, &keys), &fragment),
        None => Ok(Vec::new()),
    })??;
    if located_ids {
        for read in &mut reads {
            for row in &mut read.rows {
                renamed(row, read.branch)?;
            }
        }
    }
    Ok((plan, Some((reads, backward, own.keys.low.clone()))))
}

/// Gives `row`, read with its id last, the id naming the branch opened
/// `branch`th and the row there.
fn renamed(row: &mut Row, branch: usize) -> Result<()> {
    let Some(last) = row.last_mut() else { return Ok(()) };
    let Some(id) = row_id_of(last)? else { return Ok(()) };
    if id >= INSERTED {
        return Err(SqlError::new(Code::Api, format!("[EXTENSION] RULES.md D3775: a row id {id} of another range is past 2^54")));
    }
    *last = located(remote(branch, id)?);
    Ok(())
}

/// The keys an index scan of the primary key of `desc` by a prefix of its
/// columns reads: those that begin with the prefix. None for any other
/// scan, which reads the whole table.
fn keys_of(plan: &Plan, (db, desc): (&Db, &crate::catalog::TableDesc)) -> Option<Interval> {
    let Plan::IndexScan { probe: Probe::Prefix { equal, then: None }, index, table, .. } = plan else { return None };
    let primary = desc.primary_key()?;
    let indexes = db.catalog.indexes(table);
    let ix = indexes.into_iter().find(|ix| &ix.name == index)?;
    if ix.columns.as_slice() != primary || !ix.expressions.is_empty() || equal.is_empty() || equal.len() > primary.len() {
        return None;
    }
    let types: Vec<_> = primary.iter().take(equal.len()).filter_map(|c| desc.columns.get(*c)).map(|c| c.data_type.clone()).collect();
    let mut low = table_start(desc.span);
    crate::engine::key::encode_key(equal, &types, &mut low).ok()?;
    let high = successor(&low);
    Some(Interval { low, high })
}

/// The least key past every key beginning with `prefix`, none if none is.
fn successor(prefix: &[u8]) -> Option<Vec<u8>> {
    let mut next = prefix.to_vec();
    while let Some(last) = next.pop() {
        if last < u8::MAX {
            next.push(last.saturating_add(1));
            return Some(next);
        }
    }
    None
}
