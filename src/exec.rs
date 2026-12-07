//! Execution of physical plans, by the General Rules that produce rows. The FROM
//! product [X3.135-1986 §5.20 GR2b], WHERE and HAVING [X3.135-1986 §5.21 GR2,
//! §5.23], grouping and set functions [X3.135-1986 §5.22, §5.8], the select
//! list and DISTINCT [X3.135-1986 §5.25 GR2, GR3], UNION and ORDER BY
//! [X3.135-1986 §8.3 GR2b, GR3b], EXCEPT, INTERSECT and table value
//! constructors [ISO/IEC 9075:1992 §7.10, §7.2], with three-valued logic
//! [X3.135-1986 §5.18].
//!
//! \[DESIGN\] Each plan node becomes an iterator over rows (the
//! iterator model). Rows are pulled one at a time from the top. An
//! aggregation, DISTINCT, projection, sort, top-N sort (`sort/top.rs`),
//! EXCEPT or INTERSECT of tables' scans reads them a batch at a time where
//! it can, and so does a phase of predicate transfer (`batch/transfer.rs`)
//! (`exec/batch.rs`, EXECUTOR.BATCHES). Operators that must hold rows (sorts, grouping,
//! DISTINCT, joins and products, EXCEPT and INTERSECT, subqueries' rows)
//! hold up to their work grants of them in memory and spill the rest
//! (`exec/work.rs`, RULES.md D38). So do the rows a statement holds past
//! them, a cursor's or a write's (`exec/held.rs`).

mod answered;
mod batch;
mod counted;
mod db;
mod distinct;
mod entries;
mod eval;
mod graph_table;
mod group;
mod held;
mod invoked;
mod join;
mod json_table;
mod lent;
mod limit;
mod merged;
mod nearest;
mod parallel;
mod partition;
mod pattern;
mod point;
mod program;
pub mod progress;
mod project;
mod ptf;
mod range;
pub(crate) mod reach;
mod read;
mod recursive;
mod scan;
mod set;
mod shared;
mod sort;
pub(crate) mod spanned;
mod subquery;
mod table;
pub(crate) use table::Seed;
mod transition;
mod unnest;
mod window;
mod work;

pub(crate) use batch::bound_by;
pub(crate) use batch::spanned::judged_there;
pub(crate) use batch::{storage_counted, storage_summarized};
pub(crate) use lent::Lent;
pub use parallel::{CutPart, Recounts};
pub(crate) use parallel::{Lead, Morsels, Work, morsel_window};
pub(crate) use parallel::{constants, settled};
pub(crate) use parallel::{part_source, served};
pub(crate) use point::{AsIs, PointRead, point_operations};
pub(crate) use range::{At as RangeAt, Fold as RangeFold, RangeRead};

use crate::db::State;
use crate::error::{Code, Result, SqlError};
use crate::logical::{Cond, Expr, SortKey, Truth};
use crate::physical::Plan;
use crate::storage::{Row, sized_row};
use crate::system::SystemRead;
use crate::txn::TxId;
use crate::value::Value;

pub use batch::HeldLeaf;
pub(crate) use batch::{batch_layout, transferable};
pub use db::{Db, Opening, Shipments, Slots};
pub use entries::{Entries, is_table_access, row_entries, table_entries};
pub(crate) use eval::{COMPARED_ROWS, Escape, SCALAR_ROWS, like_escape};
pub use eval::{Heard, eval, eval_cond, quantified, warn};
pub use held::{HeldIter, HeldRows, Holdable};
pub use join::{DEFAULT_PARTITION_DEPTH, DEFAULT_PARTITIONS};
pub use recursive::{DEFAULT_MAX_ITERATIONS, WorkRows};
pub use shared::SharedRows;
pub use sort::compare_rows;
pub use transition::TransitionRows;

/// [X3.135-1986 §8.3 GR3b] `rows` sorted by `keys`, in a work area of
/// `db` that spills (RULES.md D38), for the statement of `tx`.
pub fn sort_rows(keys: &[SortKey], rows: RowIter, db: &State, tx: TxId) -> RowIter {
    sort::sort(keys, rows, db, tx)
}
pub(crate) use program::{
    Ended, Framed, Host, appropriate_among, assign_target, completed, completion, item_text, pause_most, raised, rows, run_program,
    transition_named, unhandled,
};
pub(crate) use subquery::slot_type;
pub use subquery::{DEFAULT_DECORRELATE_AFTER, Drawn, KeptSubqueries, NoSubqueries, Runner, Subqueries, SubqueryRows};

/// The rows a plan produces, each read or computed when it is pulled. The
/// iterator owns what it reads (the state, through an `Arc`, and the
/// tables' scans), so it can be kept between calls, and a cursor pulls
/// rows as it is fetched from.
pub type RowIter = Box<dyn Iterator<Item = Result<Row>> + Send>;

/// \[DESIGN\] A broken invariant between the planner and the executor, a
/// plan that names something the state does not have. SQLCODE -910, never a panic
/// (RULES.md R-ERR-1).
pub(in crate::exec) fn broken(what: &str) -> SqlError {
    SqlError::new(Code::Api, format!("[DESIGN] {what}"))
}

/// The rows of a plan that failed as it opened, which are just its error.
fn failed(e: SqlError) -> RowIter {
    Box::new(std::iter::once(Err(e)))
}

/// A function giving the rows of a plan of one kind, read as a
/// transaction sees them.
type Opened = fn(Plan, &Db, TxId) -> RowIter;

/// Rows are read as transaction `tx` sees them. A failure is the iterator's
/// next item, so it reaches the caller as an error, not a panic.
pub fn execute(plan: Plan, db: &(impl Opening + ?Sized), tx: TxId) -> RowIter {
    opened(plan, &db.opening(), tx)
}

/// `execute`'s work, in `db`.
fn opened(plan: Plan, db: &Db, tx: TxId) -> RowIter {
    // Matched by reference, the function chosen then handed the plan
    // whole at one call, so no arm adds a plan of its own, nor a copy of
    // one for its call, to the frame every level of a plan adds to the
    // stack (RULES.md R-CF-6).
    let run: Opened = match &plan {
        // [EXTENSION] and on the other ranges its keys reach (RULES.md D3774).
        Plan::SeqScan { .. } if db.jobs.ranging().spans() => return spanned::spanned(plan, db, tx, scan::scanned_plan),
        Plan::Filter { .. } if db.jobs.ranging().spans() && spanned::sent_whole(&plan, db) => {
            return spanned::spanned(plan, db, tx, filtered_here);
        }
        Plan::IndexScan { .. } if db.jobs.ranging().spans() => return spanned::spanned(plan, db, tx, scan::indexed),
        Plan::SeqScan { .. } => scan::scanned_plan,
        Plan::IndexScan { .. } => scan::indexed,
        Plan::Nearest(_) => nearest::nearest,
        Plan::Filter { .. } => filtered,
        Plan::Product { .. } | Plan::HashJoin { .. } => joined_plan,
        Plan::OuterJoin { .. } => join::outer,
        Plan::IndexJoin { .. } => join::indexed,
        Plan::MergeJoin(_) => join::merged,
        Plan::RangeJoin(_) => join::ranged,
        Plan::SemiJoin(_) => join::semi,
        Plan::MarkJoin(_) => join::mark,
        // [X3.135-1986 §5.22, §5.8]. Grouping must see every row, so it runs when the cursor opens.
        Plan::Aggregate { .. } => grouped,
        // [X3.135-1986 §5.25 GR2] apply each <value expression> to each row.
        Plan::Project { .. } => projected,
        Plan::Append { .. } => appended,
        Plan::MergeAppend { .. } => merged::merged,
        Plan::SetOp { .. } => set::operation,
        Plan::Values { .. } => set::values,
        Plan::System { .. } => system_plan,
        Plan::Sort { .. } => sorted_plan,
        // [ISO/IEC 9075-2:2023 §7.17 GR6, GR7] its counts evaluated as it opens.
        Plan::Limit { .. } => limit::limited,
        Plan::Distinct { .. } => distinct_rows,
        // [ISO/IEC 9075-2:2023 §7.17 GR2c ii] its fixpoint is found as the cursor opens.
        Plan::Recursive { .. } => recursive::recursive,
        Plan::WorkTable { .. } => recursive::work_table,
        // [ISO/IEC 9075-2:2023 §15.21 GR5a] the state change's rows, as given.
        Plan::Transition { .. } => transition::transition,
        // [DESIGN] computed by its first reader, read by each (RULES.md D1129).
        Plan::Shared(_) => shared::shared,
        // [ISO/IEC 9075-2:2023 §7.6 SR8] each row of its input with its collections' elements.
        // [ISO/IEC 9075-2:2023 §7.11] or a JSON table's rows of each.
        Plan::Unnest(u) => {
            // [GS §8] or a GRAPH_TABLE's rows of each.
            if u.graph.is_some() {
                graph_table::graph_table
            } else if u.json.is_some() {
                json_table::json_table
            } else {
                unnest::unnested
            }
        }
        // [ISO/IEC 9075-2:2023 §7.15] each row of its input with its window functions' values.
        Plan::Window { .. } => window::windowed,
        Plan::Recognize { .. } => pattern::recognized,
        // [ISO/IEC 9075-2:2023 §9.25] its component procedures run as it opens.
        Plan::Polymorphic(..) => ptf::polymorphic,
        // [DESIGN] by morsels on the workers (RULES.md D290).
        Plan::Parallel(..) => parallel::parallel,
        // [EXTENSION] as its input, counted (RULES.md D376).
        Plan::Counted(_) => counted::counted,
        // [DESIGN] its leaves read first, then its chain (RULES.md D665).
        Plan::Transfer(_) => batch::transfer_rows,
    };
    run(plan, db, tx)
}

/// The rows of the product or hash join `plan`.
#[inline(never)]
fn joined_plan(plan: Plan, db: &Db, tx: TxId) -> RowIter {
    match plan {
        Plan::Product { left, right, .. } => join::joined(*left, *right, None, db, tx),
        Plan::HashJoin { left, right, keys, .. } => join::joined(*left, *right, Some(keys), db, tx),
        Plan::SeqScan { .. }
        | Plan::Nearest(_)
        | Plan::IndexScan { .. }
        | Plan::Filter { .. }
        | Plan::OuterJoin { .. }
        | Plan::IndexJoin { .. }
        | Plan::MergeJoin(_)
        | Plan::RangeJoin(_)
        | Plan::SemiJoin(_)
        | Plan::MarkJoin(_)
        | Plan::Aggregate { .. }
        | Plan::Project { .. }
        | Plan::Append { .. }
        | Plan::MergeAppend { .. }
        | Plan::SetOp { .. }
        | Plan::Values { .. }
        | Plan::System { .. }
        | Plan::Sort { .. }
        | Plan::Limit { .. }
        | Plan::Distinct { .. }
        | Plan::Recursive { .. }
        | Plan::Unnest(..)
        | Plan::Window { .. }
        | Plan::Recognize { .. }
        | Plan::Polymorphic(..)
        | Plan::WorkTable { .. }
        | Plan::Transition { .. }
        | Plan::Shared(_)
        | Plan::Parallel(..)
        | Plan::Transfer(_)
        | Plan::Counted(_) => failed(broken("a join is not one")),
    }
}

/// [X3.135-1986 §8.3 GR2b ii] the rows of both operands of `plan`.
#[inline(never)]
fn appended(plan: Plan, db: &Db, tx: TxId) -> RowIter {
    let Plan::Append { left, right, .. } = plan else { return failed(broken("an append is not one")) };
    Box::new(execute(*left, db, tx).chain(execute(*right, db, tx)))
}

/// [ISO/IEC 9075:1992 §21.1] a system table's rows, made as it is read.
#[inline(never)]
fn system_plan(plan: Plan, db: &Db, _tx: TxId) -> RowIter {
    let Plan::System { read } = plan else { return failed(broken("a system table's read is not one")) };
    system_rows(&read, db)
}

/// The rows of the sort `plan`, or only its first ones if only those are
/// asked for.
#[inline(never)]
fn sorted_plan(plan: Plan, db: &Db, tx: TxId) -> RowIter {
    let Plan::Sort { keys, input, most, watch, .. } = plan else { return failed(broken("a sort is not one")) };
    let Some(most) = most else { return sorted(&keys, *input, &watch, (db, tx)) };
    // Of a grouping run in parallel, from its partitions' tables (RULES.md D1124).
    if let Some(rows) = parallel::top_groups((&keys, most), &input, db, tx) {
        return rows;
    }
    // A stream's batches taken as they are, if it can be, the columns the
    // keys do not read late and the first key's bound told the scans
    // (`sort/top/batched.rs`, RULES.md D379, D380).
    if batched(db) && batch::whole_width(&input, db).is_some() {
        let (late, threshold) = sort::topped_of(&keys, most, input.est());
        let columns: Vec<usize> = keys.iter().map(|k| k.column).collect();
        let bound = threshold.clone().zip(keys.first()).map(|(t, k)| (k.column, t));
        let made = batch::topped(*input, (&columns, late, bound), db, tx);
        let told = |batches| progress::told_batches(batches, watch.counted());
        return made.map_or_else(failed, |batches| sort::first_batches(&keys, told(batches), (most, threshold), db, tx));
    }
    sort::first(&keys, progress::told_rows(execute(*input, db, tx), &watch), most, db, tx)
}

/// The rows of the system table `read` reads, made now.
#[inline(never)]
fn system_rows(read: &SystemRead, db: &Db) -> RowIter {
    match read.rows(db) {
        Ok(rows) => Box::new(rows.into_iter().map(Ok)),
        Err(e) => failed(e),
    }
}

/// [X3.135-1986 §5.21 GR2] The rows of the filter `plan`.
#[inline(never)]
fn filtered(plan: Plan, db: &Db, tx: TxId) -> RowIter {
    let Plan::Filter { cond, input, .. } = plan else { return failed(broken("a filter is not one")) };
    // A grouping its input and its subqueries compute alike, read once (RULES.md D1129).
    let (input, runner) = shared::readied(&cond, *input, db, tx);
    let rows = scan::filtered_input(input, &cond, db, tx);
    filter(cond, rows, runner)
}

/// \[EXTENSION\] The rows of the filter `plan` its own range holds, a scan
/// it filters read here alone, as the other ranges filter theirs
/// (`spanned.rs`, RULES.md D3774).
#[inline(never)]
fn filtered_here(plan: Plan, db: &Db, tx: TxId) -> RowIter {
    let Plan::Filter { cond, input, .. } = plan else { return failed(broken("a filter is not one")) };
    let (input, runner) = shared::readied(&cond, *input, db, tx);
    let rows = scan::filtered_here(input, &cond, db, tx);
    filter(cond, rows, runner)
}

/// [X3.135-1986 §5.22, §5.8] The groups of the aggregation `plan`.
#[inline(never)]
fn grouped(plan: Plan, db: &Db, tx: TxId) -> RowIter {
    // Read by batches, if it can be (`exec/batch.rs`).
    if batched(db) && batch::aggregable(&plan, db) {
        return batch::aggregated(plan, db, tx);
    }
    let Plan::Aggregate { groups, collations, aggs, seeds, input, streamed, .. } = plan else {
        return failed(broken("an aggregation is not one"));
    };
    let rows = execute(*input, db, tx);
    let spec = group::Spec { groups, collations, aggs, seeds };
    // Its rows in the order of its grouping columns, a group at a time
    // (`group/streamed.rs`, RULES.md D551).
    if streamed { group::streamed_grouping(spec, rows, db, tx) } else { group::grouping(spec, rows, db, tx) }
}

/// [X3.135-1986 §8.3 GR3b] The rows of `input`, sorted by `keys`.
#[inline(never)]
fn sorted(keys: &[SortKey], input: Plan, watch: &crate::physical::Watch, (db, tx): (&Db, TxId)) -> RowIter {
    // A stream's batches sorted as they are, if it can be (`sort/vectors.rs`).
    if batched(db) && batch::whole_width(&input, db).is_some() {
        let told = |batches| progress::told_batches(batches, watch.counted());
        return batch::kept(input, db, tx).map_or_else(failed, |batches| sort::sort_batches(keys, told(batches), db, tx));
    }
    let rows = progress::told_rows(execute(input, db, tx), watch);
    sort::sort(keys, rows, db, tx)
}

/// [X3.135-1986 §5.25 GR2, GR5, §5.11 GR7] The rows of `plan`, DISTINCT.
/// Duplicates are found by the comparison rules, nulls identical.
#[inline(never)]
fn distinct_rows(plan: Plan, db: &Db, tx: TxId) -> RowIter {
    // Grouped by batches, if it can be (`batch::distinct_grouping`).
    if let Some(width) = batched(db).then(|| batch::distinct_groupable(&plan, db)).flatten() {
        return grouped(batch::distinct_grouping(plan, width), db, tx);
    }
    let Plan::Distinct { input, streamed, .. } = plan else { return failed(broken("a duplicate elimination is not one")) };
    let rows = execute(*input, db, tx);
    if streamed { group::streamed_distinct(rows) } else { distinct::distinct_of(rows, db, tx) }
}

/// [X3.135-1986 §5.21 GR2] keep the rows for which the condition is true,
/// its subqueries run by `runner`.
fn filter(cond: Cond, input: RowIter, runner: Runner) -> RowIter {
    Box::new(input.filter_map(move |r| match r.and_then(|row| Ok((eval_cond(&cond, &row, &runner)?, row))) {
        Ok((Truth::True, row)) => Some(Ok(row)),
        Ok(_) => None,
        Err(e) => Some(Err(e)),
    }))
}

/// [X3.135-1986 §5.25 GR2] Each expression of the projection `plan`
/// applied to each row of its input. Never inlined into `execute`, whose
/// frame every level of a plan adds to the stack (RULES.md R-CF-6).
#[inline(never)]
fn projected(plan: Plan, db: &Db, tx: TxId) -> RowIter {
    // Read by batches, if it can be (`exec/batch/project.rs`).
    if batched(db) && batch::projectable(&plan, db) {
        return batch::projected(plan, db, tx);
    }
    let Plan::Project { exprs, input, .. } = plan else { return failed(broken("a projection is not one")) };
    if let Some(columns) = project::Columns::of(&exprs) {
        if matches!(*input, Plan::IndexJoin { .. }) {
            return join::indexed_projected(*input, Some(columns), db, tx);
        }
        let input = execute(*input, db, tx);
        return Box::new(input.map(move |row| row.and_then(|row| columns.take(row))));
    }
    let (input, runner) = (execute(*input, db, tx), Runner::new(db, tx));
    // [ISO/IEC 9075-2:2023 §4.29.1] a row's draws of one generator are one.
    if exprs.iter().any(Expr::draws) {
        return Box::new(input.map(move |r| {
            let drawn = Drawn::new(&runner);
            r.and_then(|row| sized_row(exprs.len(), exprs.iter().map(|e| eval(e, &row, &drawn))))
        }));
    }
    Box::new(input.map(move |r| r.and_then(|row| sized_row(exprs.len(), exprs.iter().map(|e| eval(e, &row, &runner))))))
}

/// Whether a query reads its tables a batch at a time where it can, as the
/// setting EXECUTOR.BATCHES says.
pub(crate) fn batched(db: &State) -> bool {
    if let Value::Char(s) = db.settings.get(crate::settings::EXECUTOR_BATCHES) { s != "OFF" } else { true }
}

/// The value of column `i` of `row`.
fn column(row: &Row, i: usize) -> Result<&Value> {
    row.get(i).ok_or_else(|| broken(&format!("column {i} is not in a row of {} columns", row.len())))
}

// Unit tests of plans the state cannot run (RULES.md R-TEST-1, R-TEST-8).
#[cfg(test)]
mod tests;
