//! \[DESIGN\] Set functions over tables read a batch at a time (RULES.md
//! D31, `TableStorage::scan_batches`). So is an aggregation whose set
//! functions each count rows or take an expression of columns the batches
//! hold, no subquery in it, none DISTINCT, grouped by such columns or not
//! at all, of a subtree that gives batches (`stream.rs`). So is DISTINCT,
//! as a grouping by every column (`distinct_grouping`), and so are
//! projections (`project.rs`). Each function is given its column's values
//! straight from the batch, and an expression's are evaluated a vector at
//! a time where they can be (`expr.rs`, RULES.md D362). Under a filter it
//! is given only the rows the filter keeps (`judge.rs`).
//!
//! Groups are held in the work area, each the grouping values and their
//! set functions, in the order their first rows came. Groups past it are
//! made partly before they spill if their set functions write their
//! states, or else their rows are written by batch. Each partition is
//! grouped again by batch and merged by number with those held
//! (`groups.rs`). A null a set function's argument takes out raises its
//! warning [ISO/IEC 9075:1992 §6.5 GR1b], as a row at a time does. A sort,
//! EXCEPT and INTERSECT read the rows of a stream whole in the same way
//! (`keyed.rs`).

mod count;
mod counted;
mod expr;
mod first;
mod groups;
mod joined;
mod judge;
mod keyed;
mod late;
mod parted;
mod picks;
mod project;
mod runtime;
mod shaped;
mod stream;
mod told;
mod transfer;
mod typed;
mod vetted;

use std::sync::Arc;

pub(crate) use count::{storage_counted, storage_summarized};
use expr::Program;
pub(super) use first::fewer_groups;
pub(super) use groups::{SideRows, groups_of, morsel_groups, side_groups};
pub(super) use joined::{Filters, Frame, SharedTable, TABLE_ROW_BYTES, dense_wanted, gathered, rows_of};
pub(crate) use judge::bound_by;
pub(super) use keyed::{Keyed, kept, put_key, topped, whole_width};
pub(super) use late::{Bound, Deferred, grouping_texts, resolved};
pub(super) use parted::built_by_batch;
use project::Place;
pub(super) use project::{projectable, projected, vector_of};
pub(super) use runtime::{Told, taken as runtime_taken, wanted};
pub(super) use shaped::{Shaped, filter_step, outer_step, probe_step, project_step, runtime_step, semi_step, through, told_step};
pub(super) use stream::{Batches, Kept, layout, reads_by_batch, whole_batches, whole_keyed};
pub use transfer::HeldLeaf;
pub(super) use transfer::rows as transfer_rows;
pub(crate) use transfer::{batch_layout, transferable};
pub(super) use vetted::{Said, morsel as morsel_read};

use super::{Runner, eval, failed, warn};
use crate::db::State;
use crate::error::{Result, SqlState};
use crate::exec::Db;
use crate::functions::Accumulator;
use crate::logical::{AggCall, Expr};
use crate::physical::Plan;
use crate::storage::mask::index;
use crate::storage::{Batch, Bools, Cell, Column, Datetimes, Floats, Ints, Mask, Row, Sel, Texts};
use crate::txn::TxId;
use crate::value::Value;

/// What a set function takes of each row. It is a count of it, the value
/// of the column at this place of the batch, or that of an expression of a
/// row of the values at some places, its columns those of the row,
/// compiled for vectors (`project::place_of`, `expr.rs`). Of one that
/// keeps its group's first row's value of a column
/// (`functions::carried_column`, RULES.md D1201), it is the column at this
/// place itself, a null too, with no row made of it.
#[derive(Debug, Clone)]
pub(in crate::exec) enum Taken {
    Count,
    Column(usize),
    Expr(Arc<Program>),
    Kept(usize),
}

/// The place in a batch of `columns` of the column `a` keeps its group's
/// first row's value of, if it is such a set function and the batch holds
/// the column.
fn kept_place(a: &AggCall, columns: &[usize]) -> Option<usize> {
    let c = crate::functions::carried_column(a)?;
    columns.iter().position(|x| *x == c)
}

/// The row a set function that keeps its group's first row's value is
/// given of the column at `at` of row `r` of `batch`.
fn kept_row(batch: &Batch, at: usize, r: u32) -> Value {
    Value::Row(std::slice::from_ref(&batch.cell(at, index(r)).to_value()).into())
}

/// What an aggregation read by batches reads, what each set function
/// takes, and where each grouping column is in a batch.
pub(in crate::exec) struct Read {
    pub(in crate::exec) taken: Vec<Taken>,
    pub(in crate::exec) groups: Vec<usize>,
    /// Which grouping columns are grouped unpadded (`group::unpadded_keys`),
    /// none if empty.
    pub(in crate::exec) unpadded: Vec<bool>,
}

/// What each of `aggs` takes of a batch of `columns`, if each counts rows
/// or takes an expression of columns the batch holds, no subquery in it,
/// and none is DISTINCT, filtered or an inverse distribution function,
/// which rows alone take.
fn taken(aggs: &[AggCall], columns: &[usize]) -> Option<Vec<Taken>> {
    aggs.iter()
        .map(|a| match (&a.arg, a.distinct || a.filter.is_some() || a.distribution.is_some()) {
            (None, false) => Some(Taken::Count),
            (Some(e), false) => Some(match (kept_place(a, columns), project::place_of(e, columns)?) {
                (Some(at), _) => Taken::Kept(at),
                (None, Place::Column(at)) => Taken::Column(at),
                (None, Place::Const(v)) => Taken::Expr(Arc::new(Program::of(Expr::Const(v), Vec::new()))),
                (None, Place::Expr(program)) => Taken::Expr(program),
            }),
            (Some(_), true) | (None, true) => None,
        })
        .collect()
}

/// \[DESIGN\] (RULES.md D354) What a grouping by `groups`, columns of the
/// rows, computing `aggs`, reads of batches whose vectors hold the columns
/// `layout`, if it reads them so. Each grouping column must be one of
/// them, and each set function as `taken` admits.
pub(in crate::exec) fn read_for(groups: &[usize], aggs: &[AggCall], layout: &[usize]) -> Option<Read> {
    let at = groups.iter().map(|g| layout.iter().position(|c| c == g)).collect::<Option<Vec<_>>>()?;
    Some(Read { taken: taken(aggs, layout)?, groups: at, unpadded: Vec::new() })
}

/// What `plan` reads, if it is an aggregation read by batches of a
/// subtree that gives them (`stream::layout`).
pub(super) fn read_of(plan: &Plan, db: &State) -> Option<Read> {
    let Plan::Aggregate { groups, collations, aggs, seeds, input, .. } = plan else { return None };
    // Batches key groups by their values, not by a collation's sort keys,
    // but those of a collation whose key is the text itself (RULES.md
    // D1183), and make none before their rows.
    if !seeds.is_empty() {
        return None;
    }
    let unpadded = super::group::unpadded_keys(collations)?;
    let (columns, _) = layout(input, db)?;
    let at = groups.iter().map(|g| columns.iter().position(|c| c == g)).collect::<Option<Vec<_>>>()?;
    Some(Read { taken: taken(aggs, &columns)?, groups: at, unpadded })
}

/// \[DESIGN\] The width of the rows of the DISTINCT `plan`, if it is a
/// grouping of them by every column, no set function (`distinct_grouping`).
/// Its input is a stream whose batches hold every column of its rows
/// (`stream::layout`), a projection of columns, or a UNION's operands.
/// Never inlined into the
/// caller, whose frame every level of a plan adds to the stack (RULES.md
/// R-CF-6).
#[inline(never)]
pub(super) fn distinct_groupable(plan: &Plan, db: &State) -> Option<usize> {
    let Plan::Distinct { input, .. } = plan else { return None };
    whole_width(input, db)
}

/// \[DESIGN\] The DISTINCT `plan` as the grouping of its rows by every
/// column of them, of `width`, as `distinct_groupable` finds. The groups
/// are its rows, one of each set of duplicates, alike in every column
/// [X3.135-1986 §5.25 GR2,
/// GR5, §8.3 GR2b], in the order their first rows came, as DISTINCT gives
/// them, none of no rows.
#[inline(never)]
pub(super) fn distinct_grouping(plan: Plan, width: usize) -> Plan {
    let Plan::Distinct { input, est, streamed } = plan else { return plan };
    Plan::Aggregate {
        groups: (0..width).collect(),
        collations: Vec::new(),
        aggs: Vec::new(),
        seeds: Vec::new(),
        detail: String::new(),
        input,
        est,
        streamed,
        first: None,
    }
}

/// Whether `plan` is an aggregation read by batches.
pub(super) fn aggregable(plan: &Plan, db: &State) -> bool {
    let Plan::Aggregate { input, .. } = plan else { return false };
    stream::untold(input) && read_of(plan, db).is_some()
}

/// \[DESIGN\] (RULES.md D600, D1062, D15) Whether `plan` is a grouping read
/// by batches that takes a runtime filter of a grouping column to its
/// input (`told.rs`). It groups by some column, and each set function
/// takes every row or a column and raises nothing whatever rows it is
/// given. COUNT, MIN and MAX are such, and so are SUM and AVG of exact
/// values whose sum
/// the declared types keep within an exact number's digits
/// (`typed::quiet`). Any other SUM or AVG can overflow, so a group a
/// filter dropped could have raised an error.
pub(super) fn filterable(plan: &Plan, db: &State) -> bool {
    let Plan::Aggregate { groups, aggs, input, .. } = plan else { return false };
    let taken = |r: Read| r.taken.iter().all(|t| matches!(t, Taken::Count | Taken::Column(_)));
    !groups.is_empty() && aggs.iter().all(|a| typed::quiet(a, input, db)) && read_of(plan, db).is_some_and(taken)
}

/// The rows of the aggregation `plan`, one read by batches (`aggregable`).
pub(super) fn aggregated(plan: Plan, db: &Db, tx: TxId) -> super::RowIter {
    let (Some(read), Plan::Aggregate { groups, aggs, input, streamed, first, .. }) = (read_of(&plan, db), plan) else {
        return failed(super::broken("an aggregation not read by batches"));
    };
    // A bare COUNT(*), counted by the table's storage if it can (`count.rs`).
    if let Some(row) = count::counted_table(&read, &input).and_then(|table| count::counted(table, &aggs, db, tx)) {
        return Box::new(std::iter::once(row));
    }
    // MIN, MAX, COUNT, SUM and AVG of whole groups by their summaries (`count.rs`).
    let state: &State = db;
    if let Some(row) = count::bounded_table(&read, &aggs, (&input, state)).and_then(|table| count::bounded(table, (&read, &aggs), db, tx)) {
        return Box::new(std::iter::once(row));
    }
    // A column it takes only the octet length of is asked of its scan measured (RULES.md D1267).
    let stream = match late::opened_measuring(*input, (db, tx), &grouping_texts(&groups, &aggs)) {
        Ok(stream) => stream,
        Err(e) => return failed(e),
    };
    if read.groups.is_empty() {
        return match read_all(&read, &aggs, stream.batches, &Runner::new(db, tx)) {
            Ok(row) => Box::new(std::iter::once(Ok(row))),
            Err(e) => failed(e),
        };
    }
    // Its rows in the order of its grouping columns, a group at a time
    // (`groups/streamed.rs`, RULES.md D551).
    if streamed {
        return groups::streamed(read, aggs, (db, tx), stream.batches);
    }
    groups::grouped_all(&read, &aggs, (db, tx), (stream.batches, first)).unwrap_or_else(failed)
}

/// Feeds `states` the rows of one group of `batch`, as `taken` says, the
/// `given`th of those given, the rows `read_rows` of the batch. Each set
/// function takes a vector of them at a time, of values or of integers,
/// but one of an expression not evaluated by vectors takes a row at a
/// time. It is generic in how `states` come, so each caller has its own
/// copy made inline in it, a hashed grouping's one accumulator at a time
/// and a streamed one's group.
pub(in crate::exec) fn fed_group<'s>(
    states: impl IntoIterator<Item = &'s mut Box<dyn Accumulator>>,
    (taken, scratch, runner): (&[Taken], &mut Row, &Runner),
    (batch, lanes): (&Batch, &[Option<Fed<'_>>]),
    (given, read_rows): (&[u32], &[u32]),
) -> Result<()> {
    for ((state, take), lane) in states.into_iter().zip(taken).zip(lanes) {
        eliminated(group_nulled((take, lane), batch, (given, read_rows)), runner);
        match (take, lane) {
            // [X3.135-1986 §5.8 GR4b] COUNT(*) counts rows.
            (Taken::Count, _) => state.update_rows(given.len())?,
            // [X3.135-1986 §5.8 GR1] nulls taken out.
            (Taken::Column(c), _) => {
                if let Some(column) = batch.columns.get(*c) {
                    fed_column(state, (column, runner), Some(read_rows))?;
                }
            }
            (Taken::Expr(_), Some(Fed::Made(column))) => fed_column(state, (column, runner), Some(given))?,
            // Its first row's, which is all it keeps.
            (Taken::Kept(c), _) => read_rows.first().map_or(Ok(()), |&r| state.update(&kept_row(batch, *c, r)))?,
            (Taken::Expr(_), Some(Fed::Const(v))) => {
                if !v.is_null() {
                    (0..given.len()).try_for_each(|_| state.update(v))?;
                }
            }
            (Taken::Expr(program), None) => {
                for &r in read_rows {
                    let v = evaluated((&program.expr, &program.inputs), (scratch, runner), |at, slot| {
                        put_cell(batch.cell(at, index(r)), slot);
                    })?;
                    eliminated(v.is_null(), runner);
                    if !v.is_null() {
                        state.update(&v)?;
                    }
                }
            }
        }
    }
    Ok(())
}

/// The value of `e`, of a row of the values at `inputs`, as `put` writes
/// them, made in `scratch`, its values written over, its warnings heard
/// by `runner`.
fn evaluated((e, inputs): (&Expr, &[usize]), (scratch, runner): (&mut Row, &Runner), put: impl Fn(usize, &mut Value)) -> Result<Value> {
    scratch.resize(inputs.len(), Value::Null);
    for (slot, &at) in scratch.iter_mut().zip(inputs) {
        put(at, slot);
    }
    eval(e, scratch, runner)
}

/// [ISO/IEC 9075:1992 §6.5 GR1b] Raises the warning null value eliminated
/// in set function, heard by `runner`, if `any` says a set function's
/// argument took out a null.
pub(in crate::exec) fn eliminated(any: bool, runner: &Runner) {
    if any {
        warn(runner, SqlState::NULL_VALUE_ELIMINATED);
    }
}

/// Whether any of `values` at `rows`, or any at all, is null.
fn values_nulled(values: &[Value], rows: Option<&[u32]>) -> bool {
    match rows {
        Some(rows) => rows.iter().any(|&r| values.get(index(r)).is_some_and(Value::is_null)),
        None => values.iter().any(Value::is_null),
    }
}

/// Whether any of the rows `rows`, or any at all, is null, as `nulls`
/// marks them, if any is.
fn marked(nulls: Option<&Mask>, rows: Option<&[u32]>) -> bool {
    nulls.is_some_and(|marks| marks.any_of(rows))
}

/// Whether any of the rows `rows` of `column`, or any at all, is null.
fn column_nulled(column: &Column, rows: Option<&[u32]>) -> bool {
    match column {
        Column::Values(values) => values_nulled(values, rows),
        Column::Late(late) => values_nulled(late.values(), rows),
        Column::Ints(Ints { nulls, .. })
        | Column::Floats(Floats { nulls, .. })
        | Column::Texts(Texts { nulls, .. })
        | Column::Datetimes(Datetimes { nulls, .. })
        | Column::Bools(Bools { nulls, .. }) => marked(nulls.as_ref(), rows),
        Column::Nulls(nulls) => rows.map_or(nulls.rows > 0, |r| !r.is_empty()),
    }
}

/// Whether a set function that takes `take`, of `lane` if evaluated by
/// vectors, takes a null of the rows of one group of `batch`, the `given`th
/// of those given, the rows `read_rows` of the batch. One evaluated a row
/// at a time is told as it is.
fn group_nulled((take, lane): (&Taken, &Option<Fed<'_>>), batch: &Batch, (given, read_rows): (&[u32], &[u32])) -> bool {
    match (take, lane) {
        // A value kept is kept a null too, none eliminated.
        (Taken::Count | Taken::Kept(_), _) | (Taken::Expr(_), None) => false,
        (Taken::Column(c), _) => batch.columns.get(*c).is_some_and(|column| column_nulled(column, Some(read_rows))),
        (Taken::Expr(_), Some(Fed::Made(column))) => column_nulled(column, Some(given)),
        (Taken::Expr(_), Some(Fed::Const(v))) => v.is_null() && !given.is_empty(),
    }
}

/// Writes `cell`'s value over `slot`.
fn put_cell(cell: Cell<'_>, slot: &mut Value) {
    match cell {
        Cell::Value(v) => slot.clone_from(v),
        made @ (Cell::Exact(..) | Cell::Approx(_) | Cell::Text(_) | Cell::Datetime(_) | Cell::Bool(_)) => *slot = made.to_value(),
        Cell::Null => *slot = Value::Null,
    }
}

/// The finished set functions `aggs` of the rows of `batches`, as `read`
/// says, their warnings heard by `runner`.
fn read_all(read: &Read, aggs: &[AggCall], batches: Batches, runner: &Runner) -> Result<Vec<Value>> {
    let mut states: Vec<Box<dyn Accumulator>> = aggs.iter().map(|a| a.func.0.accumulator(a.result.clone())).collect();
    for kept in batches {
        let (batch, rows) = kept?;
        fed(&batch, (&read.taken, runner), rows.as_ref().map(Sel::as_slice), &mut states)?;
    }
    states.into_iter().map(Accumulator::into_value).collect()
}

/// Feeds `states`, as `taken` says, the rows of `batch` at `rows`, or all,
/// each a vector at a time (`Accumulator::update_many`, `update_rows`).
/// The warnings raised are heard by `runner`.
fn fed(batch: &Batch, (taken, runner): (&[Taken], &Runner), rows: Option<&[u32]>, states: &mut [Box<dyn Accumulator>]) -> Result<()> {
    for (state, take) in states.iter_mut().zip(taken) {
        match take {
            // [X3.135-1986 §5.8 GR4b] COUNT(*) counts rows.
            Taken::Count => state.update_rows(rows.map_or(batch.rows, <[u32]>::len))?,
            // [X3.135-1986 §5.8 GR1] nulls taken out.
            Taken::Column(at) => match batch.columns.get(*at) {
                Some(column) => {
                    eliminated(column_nulled(column, rows), runner);
                    fed_column(state, (column, runner), rows)?;
                }
                None => state.update_many(&[], rows)?,
            },
            // Its first row's, which is all it keeps.
            Taken::Kept(at) => {
                let first = rows.map_or((batch.rows > 0).then_some(0_u32), |rows| rows.first().copied());
                first.map_or(Ok(()), |r| state.update(&kept_row(batch, *at, r)))?;
            }
            // Its values evaluated a vector at a time (`expr.rs`), or, of a
            // batch of which that gives none, a row at a time.
            Taken::Expr(program) => match lane(program, batch, rows, runner) {
                Some(Fed::Made(column)) => {
                    eliminated(column_nulled(&column, None), runner);
                    fed_column(state, (&column, runner), None)?;
                }
                Some(Fed::Const(v)) => {
                    let count = rows.map_or(batch.rows, <[u32]>::len);
                    eliminated(v.is_null() && count > 0, runner);
                    state.update_many(&vec![v.clone(); count], None)?;
                }
                None => fed_by_rows(batch, (&program.expr, &program.inputs, runner), rows, state)?,
            },
        }
    }
    Ok(())
}

/// Feeds `state` the values of `column` at `rows`, or all, a vector at a
/// time, by its kind, and a vector of nulls none.
fn fed_column(state: &mut Box<dyn Accumulator>, (column, runner): (&Column, &Runner), rows: Option<&[u32]>) -> Result<()> {
    match column {
        Column::Ints(ints) => state.update_ints(ints, rows, runner.kernels()),
        Column::Floats(floats) => state.update_floats(floats, rows),
        Column::Values(values) => state.update_many(values, rows),
        Column::Texts(texts) => state.update_texts(texts, rows),
        Column::Datetimes(_) | Column::Bools(_) | Column::Late(_) => state.update_many(column.values(), rows),
        // Every value null, none taken.
        Column::Nulls(_) => Ok(()),
    }
}

/// Feeds `state` the values of `e` of the rows `rows` of `batch`, or all,
/// each evaluated as a row's is, its columns the vectors at `inputs`. The
/// warnings raised are heard by `runner`.
fn fed_by_rows(
    batch: &Batch,
    (e, inputs, runner): (&Expr, &[usize], &Runner),
    rows: Option<&[u32]>,
    state: &mut Box<dyn Accumulator>,
) -> Result<()> {
    let mut scratch = Vec::new();
    let value = |at: usize, r: usize| batch.value(at, r).unwrap_or(&Value::Null);
    let mut values = Vec::with_capacity(rows.map_or(batch.rows, <[u32]>::len));
    for r in (0..rows.map_or(batch.rows, <[u32]>::len)).map(|n| crate::storage::sel::nth(rows, n)) {
        values.push(evaluated((e, inputs), (&mut scratch, runner), |at, slot| slot.clone_from(value(at, r)))?);
    }
    eliminated(values_nulled(&values, None), runner);
    state.update_many(&values, None)
}

/// The values of `program` of the rows `rows` of `batch`, or all, a
/// constant once or else a vector at a time. It is none of a batch of
/// which that gives none.
fn lane<'b>(program: &'b Program, batch: &Batch, rows: Option<&[u32]>, runner: &dyn super::Subqueries) -> Option<Fed<'b>> {
    if let Some(v) = program.constant() {
        return Some(Fed::Const(v));
    }
    program.vectored().then(|| program.column(batch, rows, runner)).flatten().map(Fed::Made)
}

/// The values of each of `taken` that is an expression of the rows `rows`
/// of `batch`, or all, evaluated a vector at a time, where they are
/// (`expr.rs`). No statement is at hand, so a call that needs one, to
/// keep a large object it makes, gives none. So does one that would raise
/// a warning, and its rows are evaluated one by one in the statement.
pub(in crate::exec) fn lanes<'b>(taken: &'b [Taken], batch: &'b Batch, rows: Option<&'b [u32]>) -> Vec<Option<Fed<'b>>> {
    let alone = super::NoSubqueries;
    taken.iter().map(|t| if let Taken::Expr(program) = t { lane(program, batch, rows, &alone) } else { None }).collect()
}

/// An expression's values of a batch, evaluated a vector at a time, as a
/// vector made or a constant.
pub(in crate::exec) enum Fed<'b> {
    Made(Column),
    Const(&'b Value),
}

// Unit tests of which aggregations are read by batches (RULES.md R-TEST-1,
// R-TEST-8).
#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::tests::state;
    use crate::value::DataType;
    use crate::value::collation::{CASE_INSENSITIVE, CollationRef, builtin, default_pad};

    /// Verifies: [ISO/IEC 9075-2:2023 §7.13 GR2a] (Feature T431) [DESIGN] An
    /// aggregation of a scan is read by batches unless it groups by a collation
    /// that makes sort keys or makes groups before any row, which batches do
    /// not.
    ///
    /// Neither (batches) against seeds alone (rows) shows the seeds'
    /// condition. A collation that makes keys alone (rows) shows the
    /// collations', and one whose key is the text itself (batches) that it
    /// is told apart (`group::unpadded_keys`).
    #[test]
    fn seeded_aggregations_are_not_batched() {
        let st = state();
        let table = crate::catalog::QualifiedName { auth: "A".into(), ident: "E".into() };
        let count = st.functions.aggregate("COUNT").unwrap();
        let agg = AggCall {
            func: count,
            arg: None,
            distinct: false,
            result: DataType::Boolean,
            filter: None,
            distribution: None,
            label: "COUNT(*)".into(),
        };
        let scan = || Plan::SeqScan {
            watch: crate::physical::Watch::default(),
            table: table.clone(),
            columns: vec![],
            rows: 0,
            cost: 0.0_f64,
            order: vec![],
            backward: false,
            most: None,
            located: false,
        };
        let aggregate = |seeds: Vec<Vec<Value>>, collations: Vec<Option<CollationRef>>| Plan::Aggregate {
            groups: Vec::new(),
            collations,
            aggs: vec![agg.clone()],
            seeds,
            detail: String::new(),
            input: Box::new(scan()),
            est: 0.0_f64,
            streamed: false,
            first: None,
        };
        assert!(aggregable(&aggregate(Vec::new(), Vec::new()), &st));
        assert!(!aggregable(&aggregate(vec![Vec::new()], Vec::new()), &st));
        let case_insensitive = builtin().into_iter().find(|c| c.name() == CASE_INSENSITIVE).unwrap();
        let collated = CollationRef { collation: case_insensitive, pad: default_pad(CASE_INSENSITIVE) };
        assert!(!aggregable(&aggregate(Vec::new(), vec![Some(collated.clone())]), &st));
        // [ISO/IEC 9075-2:2023 §4.3.2] (RULES.md D1183) A collation whose
        // key is the text itself is grouped by batches, its column
        // unpadded. Beside another collation it is grouped by rows.
        let octets = crate::value::collation::unpadded_scalar();
        let by_octets = aggregate(Vec::new(), vec![None, Some(octets.clone())]);
        assert!(aggregable(&by_octets, &st));
        assert_eq!(read_of(&by_octets, &st).map(|read| read.unpadded), Some(vec![false, true]));
        assert!(!aggregable(&aggregate(Vec::new(), vec![Some(octets), Some(collated)]), &st));
    }
}
