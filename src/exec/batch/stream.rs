//! \[DESIGN\] Batch streams (RULES.md D31). They are the rows of a
//! subtree of a plan given a batch at a time, for an aggregation or a
//! projection over it to read. A table's scan gives them, and so does one
//! in an order, read in it and its rows gathered. A filter of one gives
//! them, told the simple conjuncts of its condition (`scan_of`) if it is in
//! none, and so does a filter of any other stream. So do an inner hash
//! join, a product and an outer join of streams [ISO/IEC 9075:1992 §7.5]
//! (`joined.rs`). So does a projection of columns of a stream, its batches
//! those columns' vectors moved, or one of expressions of its columns,
//! each evaluated of the rows a batch keeps (`project::computed`). So do
//! the rows of two streams each holding every column of their rows,
//! alike (`Plan::Append`, UNION ALL). A chain of them is gathered with no
//! frame each, each operand opened once those before it are read.
//!
//! A batch holds a vector of each column of the subtree's rows it reads,
//! in order of `Stream::columns`, and the rows of it a filter kept, if one
//! did.

use std::sync::Arc;

use super::joined;
use super::judge::Judging;
use super::late::{Deferred, resolved};
use super::picks::{pick, picked};
use super::project::{computed, place_of};
use super::runtime::{self, Told};
use super::told;
use super::vetted::{self, Filtering, Said};
use crate::catalog::QualifiedName;
use crate::db::State;
use crate::error::Result;
use crate::exec::Db;
use crate::exec::Runner;
use crate::exec::scan::{batch_rows, of_table};
use crate::logical::{Window, pushed_conjuncts};
use crate::physical::{JoinKey, Plan, Watch};
use crate::storage::{Batch, Conjunct, Conjunction, Sel};
use crate::txn::{TxId, watched_scan};

/// A batch, and the rows of it a filter kept, if one did.
pub(in crate::exec) type Kept = (Batch, Option<Sel>);

/// What a stream gives, a batch at a time.
pub(in crate::exec) type Batches = Box<dyn Iterator<Item = Result<Kept>> + Send>;

/// \[DESIGN\] A subtree's rows, a batch at a time.
pub(super) struct Stream {
    /// Its batches.
    pub(super) batches: Batches,
    /// The column of the subtree's rows each vector of a batch holds.
    pub(super) columns: Vec<usize>,
}

/// The columns of `plan`'s rows its batches hold, and the width of its
/// rows, if it is a subtree that gives batches.
pub(in crate::exec) fn layout(plan: &Plan, db: &State) -> Option<(Vec<usize>, usize)> {
    match plan {
        Plan::SeqScan { table, columns, located: false, .. } => Some((columns.clone(), db.catalog.table(table)?.columns.len())),
        Plan::Filter { input, .. } => layout(input, db),
        // [EXTENSION] a counted operator's, its input's (RULES.md D378).
        Plan::Counted(c) => layout(&c.input, db),
        // A chain's after a phase of predicate transfer, or a leaf's it held (RULES.md D665).
        Plan::Transfer(t) => super::transfer::layout(t, db),
        Plan::Product { .. } | Plan::HashJoin { .. } | Plan::OuterJoin { .. } | Plan::SemiJoin(_) | Plan::MarkJoin(_) => {
            joined::layout(plan, db)
        }
        Plan::Project { exprs, input, .. } => {
            let (columns, _) = layout(input, db)?;
            exprs.iter().all(|e| place_of(e, &columns).is_some()).then(|| ((0..exprs.len()).collect(), exprs.len()))
        }
        // A whole sort's batches hold every column of its rows, if its
        // input's do (RULES.md D380).
        Plan::Sort { input, most: None, .. } => {
            let (columns, width) = layout(input, db)?;
            columns.iter().copied().eq(0..width).then(|| ((0..width).collect(), width))
        }
        Plan::Window { window, .. } => windowed_layout(window, db),
        // A top-N's first rows, few, made batches (D380).
        Plan::Limit { input, .. } => matches!(**input, Plan::Sort { most: None, .. }).then(|| layout(input, db)).flatten(),
        // Rows made row by row, gathered (RULES.md D600).
        Plan::IndexScan { .. } | Plan::IndexJoin { .. } | Plan::MergeJoin(_) | Plan::Aggregate { .. } | Plan::Distinct { .. } => {
            told::gathered_layout(plan, db)
        }
        Plan::Append { .. } => {
            let mut held = None;
            for operand in appended(plan) {
                let made = layout(operand, db)?;
                // Each operand's batches hold every column of its rows, alike.
                if !made.0.iter().copied().eq(0..made.1) || held.as_ref().is_some_and(|h| h != &made) {
                    return None;
                }
                held = Some(made);
            }
            held
        }
        // A located scan's rows end in their ids, which no batch holds.
        Plan::SeqScan { located: true, .. }
        | Plan::Nearest(_)
        | Plan::RangeJoin(_)
        | Plan::Sort { .. }
        | Plan::MergeAppend { .. }
        | Plan::SetOp { .. }
        | Plan::Values { .. }
        | Plan::System { .. }
        | Plan::Recursive { .. }
        | Plan::Unnest(..)
        | Plan::Polymorphic(..)
        | Plan::Recognize { .. }
        | Plan::WorkTable { .. }
        | Plan::Transition { .. } => None,
        // A subplan computed once gives its rows gathered, as its plan
        // lays them out (RULES.md D1129).
        Plan::Shared(s) => layout(&s.input, db),
        // A pipeline run in parallel, by batch (`parallel/batches.rs`).
        Plan::Parallel(p) => parallel_layout(&p.input, db),
    }
}

/// The operands of the chain of appends `plan`, in order, gathered on a
/// stack of their own: a chain is as long as its statement's UNIONs, and
/// a frame each would overflow the thread's (RULES.md R-CF-6).
fn appended(plan: &Plan) -> Vec<&Plan> {
    let (mut stack, mut out) = (vec![plan], Vec::new());
    while let Some(at) = stack.pop() {
        if let Plan::Append { left, right, .. } = at {
            stack.push(right);
            stack.push(left);
        } else {
            out.push(at);
        }
    }
    out
}

/// `appended`, of a chain owned.
fn appended_owned(plan: Plan) -> Vec<Plan> {
    let (mut stack, mut out) = (vec![plan], Vec::new());
    while let Some(at) = stack.pop() {
        if let Plan::Append { left, right, .. } = at {
            stack.push(*right);
            stack.push(*left);
        } else {
            out.push(at);
        }
    }
    out
}

/// The layout of `input`, a part run in parallel: a window's over batches,
/// its partitions computed on the part's threads, or a pipeline's.
fn parallel_layout(input: &Plan, db: &State) -> Option<(Vec<usize>, usize)> {
    if let Plan::Window { window, .. } = input {
        return windowed_layout(window, db);
    }
    // A grouping that takes filters, its groups gathered (RULES.md D1063);
    // any other grouping, alone or under its HAVING (RULES.md D1072).
    if let Some(grouping) = super::parted::grouping_in(input) {
        return told::gathered_layout(grouping, db);
    }
    if crate::exec::parallel::pipelined(input) { layout(input, db) } else { told::part_layout(input) }
}

/// [ISO/IEC 9075-2:2023 §7.15] The layout of a window over batches: every
/// column of its input's rows, those its input's batches do not hold
/// nulls, and a column of each call (RULES.md D560).
fn windowed_layout(window: &Window<Plan>, db: &State) -> Option<(Vec<usize>, usize)> {
    // A sort under it is read as its input's batches, made rows' width.
    let read = if let Plan::Sort { input, most: None, .. } = &window.input { input } else { &window.input };
    let (_, width) = layout(read, db)?;
    let all = width.checked_add(window.calls.len())?;
    crate::exec::window::admits_batches(window).then(|| ((0..all).collect(), all))
}

/// \[DESIGN\] (RULES.md D600) Whether `plan` gives batches of its own,
/// no operator run row by row whose rows a stream gathers (`told.rs`)
/// among them but below a hash or semi join, which reads such an operand
/// by batch only to tell it its filters. An operator above that decides
/// to read by batch asks this, so a grouping, a sort or a DISTINCT over
/// an index scan reads it row by row, as its order or its stop asks.
pub(super) fn untold(plan: &Plan) -> bool {
    match plan {
        Plan::IndexScan { .. } | Plan::IndexJoin { .. } | Plan::MergeJoin(_) | Plan::Aggregate { .. } | Plan::Distinct { .. } => false,
        Plan::Filter { input, .. } | Plan::Project { input, .. } | Plan::Sort { input, .. } | Plan::Limit { input, .. } => untold(input),
        Plan::Counted(c) => untold(&c.input),
        // A held leaf's batches are its own (RULES.md D668).
        Plan::Transfer(t) => t.input().is_none_or(untold),
        // A mark join gives its left's batches on, marked (RULES.md D643).
        Plan::MarkJoin(m) => untold(&m.left),
        Plan::Parallel(p) => untold(&p.input),
        Plan::Append { .. } => appended(plan).into_iter().all(untold),
        Plan::Product { left, right, .. } | Plan::OuterJoin { left, right, .. } => untold(left) && untold(right),
        Plan::SeqScan { .. }
        | Plan::HashJoin { .. }
        | Plan::SemiJoin(_)
        | Plan::Nearest(_)
        | Plan::RangeJoin(_)
        | Plan::MergeAppend { .. }
        | Plan::SetOp { .. }
        | Plan::Values { .. }
        | Plan::System { .. }
        | Plan::Recursive { .. }
        | Plan::Unnest(..)
        | Plan::Window { .. }
        | Plan::Polymorphic(..)
        | Plan::Recognize { .. }
        | Plan::WorkTable { .. }
        | Plan::Transition { .. }
        | Plan::Shared(_) => true,
    }
}

/// Whether every table `plan` scans reads by batch (`TableStorage::reads_by_batch`).
pub(in crate::exec) fn reads_by_batch(plan: &Plan, db: &State) -> bool {
    reads(plan, db, false)
}

/// `reads_by_batch`, of `plan` an operand of an inner hash join if
/// `joined`, whose operators run row by row that take its runtime filters
/// read by batch too, their rows gathered (RULES.md D600, `told.rs`).
pub(super) fn reads(plan: &Plan, db: &State, joined: bool) -> bool {
    match plan {
        // A scan in an order too, merged by batch
        // (`TableStorage::scan_ordered_batches`).
        Plan::SeqScan { table, located, .. } => !located && db.storage_of(table).is_ok_and(|s| s.reads_by_batch()),
        // A whole sort gives batches gathered of its input's, so it reads
        // by batch where its input does (RULES.md D380).
        Plan::Filter { input, .. } | Plan::Project { input, .. } | Plan::Sort { input, most: None, .. } => reads(input, db, joined),
        Plan::Limit { input, .. } => matches!(**input, Plan::Sort { most: None, .. }) && reads(input, db, joined),
        Plan::Counted(c) => reads(&c.input, db, joined),
        Plan::Transfer(t) => t.input().is_none_or(|input| reads(input, db, joined)),
        Plan::Append { .. } => appended(plan).into_iter().all(|operand| reads(operand, db, joined)),
        Plan::Product { left, right, .. } | Plan::OuterJoin { left, right, .. } => reads(left, db, joined) && reads(right, db, joined),
        Plan::HashJoin { left, right, .. } => reads(left, db, true) && reads(right, db, true),
        Plan::IndexScan { .. } | Plan::IndexJoin { .. } | Plan::MergeJoin(_) | Plan::Aggregate { .. } | Plan::Distinct { .. } => {
            joined && told::reads(plan, db)
        }
        Plan::SemiJoin(s) => reads(&s.left, db, true) && reads(&s.right, db, true),
        // Its right's rows are held as the row path holds them.
        Plan::MarkJoin(m) => reads(&m.left, db, joined),
        Plan::Window { window, .. } => reads(&window.input, db, joined),
        Plan::Nearest(_)
        | Plan::RangeJoin(_)
        | Plan::Sort { .. }
        | Plan::MergeAppend { .. }
        | Plan::SetOp { .. }
        | Plan::Values { .. }
        | Plan::System { .. }
        | Plan::Recursive { .. }
        | Plan::Unnest(..)
        | Plan::Polymorphic(..)
        | Plan::Recognize { .. }
        | Plan::WorkTable { .. }
        | Plan::Transition { .. }
        | Plan::Shared(_) => false,
        // A grouping that takes filters is read by batch by a join that
        // tells it them, as it is run alone (RULES.md D1063).
        Plan::Parallel(p) => {
            let streams = matches!(p.input, Plan::Window { .. }) || crate::exec::parallel::pipelined(&p.input);
            (streams || super::parted::grouping(plan, db)) && reads(&p.input, db, joined)
        }
    }
}

/// The batches of `plan`, a scan in an order (`TableStorage::scan_ordered`),
/// read in it: by batch where its table merges so, else its rows merged and
/// gathered. A grouping or a join over it gives its rows in that order, as
/// the planner relies on.
///
/// # Errors
///
/// As `batches`.
fn ordered_batches(plan: Plan, db: &Db, tx: TxId) -> Result<Batches> {
    if let Plan::SeqScan { table, columns, order, backward, most, watch, .. } = &plan {
        let storage = Arc::clone(db.storage_of(table)?);
        if let Some(batches) = storage.scan_ordered_batches(tx, columns, (order, *backward, *most), None) {
            let counts = (db.tx.stop_of(tx), watch.counted().cloned());
            return Ok(Box::new(watched_scan(batches, counts, batch_rows, of_table(db, table)).map(|b| b.map(|b| (b, None)))));
        }
    }
    let columns = layout(&plan, db).map(|l| l.0).unwrap_or_default();
    Ok(joined::gathered(crate::exec::execute(plan, db, tx), &columns))
}

/// The batches of `plan`, a subtree that gives them (`layout`), as `tx`
/// sees its rows.
///
/// # Errors
///
/// A table's storage missing; a hash join's right operand's errors.
pub(super) fn open(plan: Plan, db: &Db, tx: TxId) -> Result<Stream> {
    let (columns, _) = layout(&plan, db).ok_or_else(|| crate::exec::broken("a plan that gives no batches"))?;
    let batches = whole_batches(plan, db, tx)?;
    Ok(Stream { batches, columns })
}

/// \[DESIGN\] (RULES.md D361) The batches of `plan`, a subtree that gives
/// them (`layout`), as the stream is read whole: its scans' columns no
/// operator of it reads given late where one drops rows (`late.rs`), and
/// decoded as each batch is given, of the rows kept alone.
///
/// # Errors
///
/// As `open`.
pub(in crate::exec) fn whole_batches(plan: Plan, db: &Db, tx: TxId) -> Result<Batches> {
    whole_told(plan, (db, tx), Vec::new())
}

/// As `whole_batches`, its scans told the runtime filters `told`
/// (RULES.md D600).
///
/// # Errors
///
/// As `open`.
pub(super) fn whole_told(plan: Plan, (db, tx): (&Db, TxId), told: Vec<Told>) -> Result<Batches> {
    let width = layout(&plan, db).map_or(0, |(_, width)| width);
    Ok(resolved(batches_with(plan, (db, tx), &Deferred::all(width).with_told(told))?, crate::db::kernels::chosen(db)))
}

/// \[DESIGN\] (RULES.md D1221) As `whole_batches`, for a join that builds
/// of `plan` and finds the rows it built by `keys` alone. A grouping run
/// in parallel whose every grouping column is a key is asked for its
/// groups in any order (`parted::keyed_whole`).
///
/// # Errors
///
/// As `open`.
pub(in crate::exec) fn whole_keyed(plan: Plan, keys: &[JoinKey], db: &Db, tx: TxId) -> Result<Batches> {
    let width = layout(&plan, db).map_or(0, |(_, width)| width);
    let asked = Deferred::all(width).in_any_order(super::parted::keyed_whole(&plan, keys));
    Ok(resolved(batches_with(plan, (db, tx), &asked)?, crate::db::kernels::chosen(db)))
}

/// A function giving the batches of a plan of one kind, its columns the
/// operators above leave unread as the `Deferred` says.
type Batched = fn(Plan, (&Db, TxId), &Deferred) -> Result<Batches>;

/// The batches of `plan`, a subtree that gives them (`layout`). Each kind
/// of plan is made by a function of its own, chosen by reference and
/// handed the plan at one call, so this one's frame, which each level of
/// a plan adds to the stack, holds none of their locals and no copy of a
/// plan for each (RULES.md R-CF-6).
///
/// # Errors
///
/// As `open`.
pub(super) fn batches(plan: Plan, db: &Db, tx: TxId) -> Result<Batches> {
    batches_with(plan, (db, tx), &Deferred::default())
}

/// As `batches`, its scans' columns `deferred` leaves unread given late
/// where it says an operator above drops rows (RULES.md D361).
///
/// # Errors
///
/// As `open`.
pub(super) fn batches_with(plan: Plan, (db, tx): (&Db, TxId), deferred: &Deferred) -> Result<Batches> {
    if !deferred.filters().is_empty() {
        let (kept, here) = runtime::parted(&plan, deferred.filters(), db);
        if !here.is_empty() {
            return judged_above(plan, (db, tx), &deferred.clone().with_told(kept), here);
        }
    }
    made_of(&plan)(plan, (db, tx), deferred)
}

/// The function that gives the batches of a plan of `plan`'s kind.
fn made_of(plan: &Plan) -> Batched {
    match plan {
        Plan::SeqScan { .. } => scan_batches,
        Plan::Filter { .. } => filter_batches,
        Plan::Product { .. } | Plan::HashJoin { .. } | Plan::OuterJoin { .. } | Plan::SemiJoin(_) | Plan::MarkJoin(_) => {
            joined::batches_with
        }
        Plan::Project { .. } => projected_batches,
        Plan::Append { .. } => appended_batches,
        Plan::Counted(_) => super::counted::batches,
        Plan::Transfer(_) => super::transfer::batches,
        Plan::Window { .. } => window_batches,
        Plan::IndexScan { .. } => told::index_batches,
        Plan::IndexJoin { .. } => told::index_join_batches,
        Plan::MergeJoin(_) => told::merge_batches,
        Plan::Aggregate { .. } | Plan::Distinct { .. } => told::grouped_batches,
        Plan::Nearest(_)
        | Plan::RangeJoin(_)
        | Plan::MergeAppend { .. }
        | Plan::SetOp { .. }
        | Plan::Values { .. }
        | Plan::System { .. }
        | Plan::Recursive { .. }
        | Plan::Unnest(..)
        | Plan::Polymorphic(..)
        | Plan::Recognize { .. }
        | Plan::WorkTable { .. }
        | Plan::Transition { .. } => none,
        Plan::Shared(_) => told::shared_batches,
        Plan::Parallel(..) => super::parted::batches,
        Plan::Sort { .. } => sorted_batches,
        Plan::Limit { .. } => topped_batches,
    }
}

/// \[DESIGN\] (RULES.md D380) The batches of `plan`, a whole sort whose
/// input's batches hold every column of its rows: its rows sorted, given
/// as batches, its input told the runtime filters it is (RULES.md D600).
///
/// # Errors
///
/// As `batches`; a spill's; a cancel; SQLCODE -910 of a sort of its first
/// rows alone, which gives none.
fn sorted_batches(plan: Plan, (db, tx): (&Db, TxId), deferred: &Deferred) -> Result<Batches> {
    let below = runtime::taken(&plan, deferred.filters(), db).0;
    let Plan::Sort { keys, input, most: None, .. } = plan else { return Err(crate::exec::broken("a sort that gives no batches")) };
    let width = layout(&input, db).map_or(0, |(_, width)| width);
    crate::exec::sort::sorted_out(&keys, whole_told(*input, (db, tx), below)?, width, db, tx)
}

/// \[DESIGN\] (RULES.md D380) The batches of `plan`, the first rows of a
/// whole sort whose input's batches hold every column of its rows: those
/// rows, as the top-N makes them (`sort::first_batches`), made batches.
///
/// # Errors
///
/// As the top-N's rows; SQLCODE -910 of a plan not of a top-N whose
/// batches hold every column of its rows.
fn topped_batches(plan: Plan, (db, tx): (&Db, TxId), _deferred: &Deferred) -> Result<Batches> {
    let (_, width) = layout(&plan, db).ok_or_else(|| crate::exec::broken("a top-N that gives no batches"))?;
    let rows = crate::exec::execute(plan, db, tx).map(|row| row.map(|r| (crate::storage::RowId::default(), r)));
    let batches = crate::storage::batches_of(Box::new(rows), &(0..width).collect::<Vec<_>>());
    Ok(Box::new(batches.map(|b| b.map(|b| (b, None)))))
}

/// \[DESIGN\] (RULES.md D560) The batches of `plan`, a window over
/// batches (`window/batched.rs`).
///
/// # Errors
///
/// As its input's batches.
fn window_batches(plan: Plan, (db, tx): (&Db, TxId), _deferred: &Deferred) -> Result<Batches> {
    crate::exec::window::window_batches(plan, db, tx)
}

/// Of a plan that gives no batches: none.
///
/// # Errors
///
/// SQLCODE -910, always.
fn none(_plan: Plan, _at: (&Db, TxId), _deferred: &Deferred) -> Result<Batches> {
    Err(crate::exec::broken("a plan that gives no batches"))
}

/// The batches of `plan`, a subtree that gives them, its scans told the
/// filters `deferred` holds, each of `here` judged of the batches it
/// gives (RULES.md D369).
///
/// # Errors
///
/// As `open`.
fn judged_above(plan: Plan, (db, tx): (&Db, TxId), deferred: &Deferred, here: Vec<Told>) -> Result<Batches> {
    let columns = layout(&plan, db).map(|l| l.0).unwrap_or_default();
    // Its operator's own batches: an inner hash join's filter its right
    // alone takes is among those it is told and judged above it too.
    let made = made_of(&plan)(plan, (db, tx), deferred)?;
    Ok(runtime::applied(made, here, &columns, (db, false)))
}

/// The batches of `scan`, a table's scan: in an order if it is in one.
///
/// # Errors
///
/// As `batches`.
fn scan_batches(scan: Plan, (db, tx): (&Db, TxId), deferred: &Deferred) -> Result<Batches> {
    let Plan::SeqScan { table, columns, order, watch, .. } = &scan else { return Err(crate::exec::broken("a scan is not one")) };
    if order.is_empty() { scan_of((table, columns, None, watch), deferred, db, tx) } else { ordered_batches(scan, db, tx) }
}

/// The batches of `input` that `cond` keeps: of a scan's, its simple
/// conjuncts told the scan, unless it is in an order.
///
/// # Errors
///
/// As `batches`.
fn filter_batches(plan: Plan, (db, tx): (&Db, TxId), deferred: &Deferred) -> Result<Batches> {
    let Plan::Filter { cond, input, .. } = plan else { return Err(crate::exec::broken("a filter is not one")) };
    let below = deferred.filtered(&cond).with_told(deferred.filters().to_vec());
    // A grouping its input and its subqueries compute alike, read once (RULES.md D1129).
    let (input, runner) = crate::exec::shared::readied(&cond, *input, db, tx);
    // An input that is no scan is read from here, so each filter over a
    // join of a deep chain adds one call to the stack, not two (RULES.md
    // R-CF-6).
    let said = Arc::new(Said::default());
    let (inner, columns) = if scanned(&input) {
        told(input, (&cond, &said), (db, tx), &below)?
    } else {
        let columns = layout(&input, db).map(|l| l.0).unwrap_or_default();
        (batches_with(input, (db, tx), &below)?, columns)
    };
    Ok(filtered(inner, (Judging::over_scan(&cond, &columns).hearing(Some(&said)), runner)))
}

/// Whether `plan`, a filter's input, is one `told` reads: a scan in no
/// order, which it tells the filter's simple conjuncts, or a counted
/// operator, whose rows it counts.
fn scanned(plan: &Plan) -> bool {
    if let Plan::SeqScan { order, .. } = plan { order.is_empty() } else { matches!(plan, Plan::Counted(_)) }
}

/// The batches of `inner`, the input of a filter of `cond`, its scans'
/// columns `below` leaves unread given late, and the columns they hold:
/// of a scan's, its simple conjuncts told the scan, unless it is in an
/// order; \[EXTENSION\] of a counted scan's too, counted (RULES.md D378).
///
/// # Errors
///
/// As `batches`.
fn told(inner: Plan, cond: Filtering<'_>, (db, tx): (&Db, TxId), below: &Deferred) -> Result<(Batches, Vec<usize>)> {
    if let Plan::Counted(c) = inner {
        return super::counted::through(*c, db, |input| told(input, cond, (db, tx), below));
    }
    if let Plan::SeqScan { table, columns, order, watch, .. } = &inner
        && order.is_empty()
    {
        return Ok((scan_of((table, columns, Some(cond), watch), below, db, tx)?, columns.clone()));
    }
    let columns = layout(&inner, db).map(|l| l.0).unwrap_or_default();
    Ok((batches_with(inner, (db, tx), below)?, columns))
}

/// The batches of the projection of `input` by `exprs`.
///
/// # Errors
///
/// As `batches`.
fn projected_batches(plan: Plan, (db, tx): (&Db, TxId), deferred: &Deferred) -> Result<Batches> {
    let Plan::Project { exprs, input, .. } = plan else { return Err(crate::exec::broken("a projection is not one")) };
    let input = *input;
    let columns = layout(&input, db).map(|l| l.0).unwrap_or_default();
    let below = if deferred.any() || deferred.any_order() { deferred.projected(&exprs) } else { Deferred::default() };
    let below = below.with_told(runtime::projected(&exprs, deferred.filters()));
    let inner = batches_with(input, (db, tx), &below)?;
    if let Some(picks) = picked(&exprs, &columns) {
        return Ok(Box::new(inner.map(move |kept| kept.map(|(batch, rows)| (pick(batch, &picks), rows)))));
    }
    let places = exprs.iter().map(|e| place_of(e, &columns)).collect::<Option<Vec<_>>>();
    let places = places.ok_or_else(|| crate::exec::broken("a projection that gives no batches"))?;
    Ok(computed(inner, places, Runner::new(db, tx)))
}

/// The batches of `chain`, appended streams: each operand opened once
/// those before it are read, an error opening one given in its place.
///
/// # Errors
///
/// SQLCODE -910 if `chain` is no append.
fn appended_batches(chain: Plan, (db, tx): (&Db, TxId), _deferred: &Deferred) -> Result<Batches> {
    if !matches!(chain, Plan::Append { .. }) {
        return Err(crate::exec::broken("an append is not one"));
    }
    let later = db.clone();
    let operands = appended_owned(chain).into_iter();
    Ok(Box::new(operands.flat_map(move |operand| batches(operand, &later, tx).unwrap_or_else(|e| Box::new(std::iter::once(Err(e)))))))
}

/// A scan's batches (`TableStorage::scan_batches`), its columns `deferred` leaves unread late (RULES.md D361), told a sort's
/// bound above if there is one (D379) and the ranges of the runtime filters told it, then judged by each of those filters, no
/// row filtered by the condition yet (D369). It says to its filter what it judged of each batch (D1266), of no conjunct that can
/// raise, which the filter judges itself (D15). Its batches are counted as its node's rows read (D2642).
fn scan_of(scan: (&QualifiedName, &[usize], Option<Filtering<'_>>, &Watch), deferred: &Deferred, db: &Db, tx: TxId) -> Result<Batches> {
    let storage = Arc::clone(db.storage_of(scan.0)?);
    let mut pushed = scan.2.and_then(|(cond, _)| pushed_conjuncts(cond));
    let told = deferred.filters();
    let mut more: Vec<Conjunct> = told.iter().flat_map(|t| t.filter.range_conjuncts(t.column)).collect();
    // A sort's bound told the scan beside the filter's (RULES.md D379).
    more.extend(deferred.told());
    if !more.is_empty() {
        pushed.get_or_insert_with(|| Conjunction(Vec::new())).0.extend(more);
    }
    let read = vetted::scanned(storage, tx, (scan.1, pushed.as_ref()), deferred, scan.2.map(|(_, said)| said));
    let counts = (db.tx.stop_of(tx), scan.3.counted().cloned());
    let batches = Box::new(watched_scan(read, counts, |(b, _)| batch_rows(b), of_table(db, scan.0)));
    Ok(runtime::applied(batches, told.to_vec(), scan.1, (db, true)))
}

/// `inner`'s batches, each with the rows of those kept that `judging`
/// keeps. A batch whose judgment raises an error gives first the rows a
/// filter read row by row would give before it (`Judging::in_order_of`),
/// then the error of the first row that raises one, so a reader that
/// stops at one of those rows, as EXISTS does, sees what it would row by
/// row (RULES.md D15).
pub(super) fn filtered(inner: Batches, (judging, runner): (Judging, Runner)) -> Batches {
    Box::new(inner.flat_map(move |kept| {
        let judged = kept.map(|(batch, rows)| match judging.kept_of(&batch, rows.as_deref(), &runner) {
            Ok(judged) => vec![Ok((batch, Some(judged)))],
            Err(e) => {
                let (before, failed) = judging.in_order_of(&batch, rows.as_deref(), &runner);
                vec![Ok((batch, Some(before))), Err(failed.unwrap_or(e))]
            }
        });
        judged.unwrap_or_else(|e| vec![Err(e)])
    }))
}
