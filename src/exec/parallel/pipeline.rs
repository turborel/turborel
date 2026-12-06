//! \[DESIGN\] A pipeline run by morsels (RULES.md D290, D292). Each table
//! it reads is split into morsels by its engine (`TableStorage::split`),
//! and each morsel's rows are taken through the steps over them, a filter's, a
//! projection's, a hash join's probe, a LEFT join's (RULES.md D1076) and
//! a hashed semi join's or antijoin's (RULES.md D1075), one row at a time
//! through them all, each as it is asked for (`parallel/rows.rs`, RULES.md
//! D1150), as Leis et al., "Morsel-Driven Parallelism" (2014), run a
//! pipeline fragment on a morsel. The steps are those of the plan,
//! applied as its operators apply them, so a morsel gives the rows, in the
//! order, and raises the error, the plan's operators would of those of its
//! table.
//!
//! An index scan's morsels are parts of its range of keys
//! (`parallel/indexed.rs`).
//!
//! The morsels of the operands of a UNION ALL are numbered on, the left's
//! first, so their rows come in the order the append gives them. A filter
//! over a table tells its scan its simple conditions, as `exec/scan.rs`
//! does, and judges every row itself still.
//!
//! A hash join's operand is built before its probing side is split, so
//! its runtime filters (RULES.md D369, D389) go down the probing side as
//! the serial stream takes them (`batch/runtime.rs`). A scan is told a
//! filter's range among the conjuncts its split judges, so a morsel skips
//! what lies outside it, and a step right after the operator a filter
//! stops at judges the filters of a morsel's batches. A scan is told a
//! filter's keys beside its range (RULES.md D1294), which a column store
//! asks of each run before it decodes the other columns, while that
//! leaves few rows of a run. The step and the probe still judge the rows
//! it gives. A morsel read a row at a time passes the step by, as
//! a filter keeps only rows the join would drop.

use std::sync::Arc;

use super::cut::Cutting;
use super::indexed::Scanned;
use super::passes::Passes;
use super::probe::spilled::{Keep, Passed};
use super::probe::{Built, Table, built_within};
use super::{Held, Limit};
use crate::catalog::QualifiedName;
use crate::db::State;
use crate::error::Result;
use crate::exec::Db;
use crate::exec::batch::{Told, runtime_taken as taken, wanted};
use crate::exec::{Runner, broken, eval};
use crate::logical::{Cond, Expr, Unnest, pushed_conjuncts};
use crate::physical::cost::spill::passes_of;
use crate::physical::{Count, JoinKey, NodeCount, Plan, Watch};
use crate::settings::EXECUTOR_MORSEL_ROWS;
use crate::storage::{Conjunct, Conjunction, Row, Split, Tally};
use crate::txn::TxId;

/// \[DESIGN\] The most steps a pipeline takes a row through (RULES.md
/// R-CF-6), each a level of a plan the planner walked no deeper than this.
const MAX_STEPS: usize = 1024;

/// A step a row is taken through.
pub(super) enum Step {
    /// [X3.135-1986 §5.21 GR2] kept only if the condition is true of it.
    Filter(Cond),
    /// [X3.135-1986 §5.25 GR2] each expression of it.
    Project(Vec<Expr>),
    /// [X3.135-1986 §5.20 GR2b] joined with each row of the built operand
    /// whose keys equal its own.
    Probe(Arc<Table>),
    /// [ISO/IEC 9075:1992 §7.5 GR4, GR5b] joined with each row of the
    /// built operand whose keys equal its own, or with nulls if none does
    /// (RULES.md D1076).
    Outer(Arc<Table>),
    /// [X3.135-1986 §5.17 GR2, GR3] kept if a row of the built operand
    /// matches it, or of an antijoin if none does (RULES.md D1075).
    Semi(Arc<Table>, Arc<SemiOf>),
    /// \[DESIGN\] (RULES.md D389) kept if hash joins' runtime filters
    /// stopped at an operator may match it; judged by batch alone.
    Runtime(Vec<Told>),
    /// \[EXTENSION\] counted, as the rows of a counted operator, each
    /// morsel's added once (RULES.md D378).
    Count(Arc<NodeCount>),
    /// \[DESIGN\] (RULES.md D1240) kept if its keys fall in the cells of
    /// the pass of a hash join built in parts that the probe next to it
    /// probes.
    Kept(Arc<Keep>),
    /// \[DESIGN\] (RULES.md D1605) joined with each row its lateral
    /// derived table's query, planned with slots, makes of it
    /// (`exec/unnest/lateral.rs`).
    Lateral(Arc<Unnest<()>>),
    /// \[DESIGN\] (RULES.md D3989) joined as the index join of this plan
    /// joins it, its left operand taken out (`parallel/rows.rs`).
    Index(Arc<Plan>),
}

/// What a semi join that is a step asks beyond its keys. That is whether it is an
/// antijoin, the rest of its condition, and its operands' widths.
pub(super) struct SemiOf {
    pub(super) anti: bool,
    pub(super) cond: Option<Cond>,
    pub(super) widths: (usize, usize),
}

/// The morsels of one table's split and the steps over its rows, the
/// first applied first. Of a table's scan it holds the columns it reads and its
/// width, which its batches hold (`parallel/batched.rs`).
pub(super) struct Branch {
    pub(super) split: Arc<dyn Split>,
    pub(super) steps: Vec<Step>,
    pub(super) scanned: Option<(Vec<usize>, usize)>,
    /// \[DESIGN\] (RULES.md D1266) Whether its scan was told the conjuncts
    /// of the condition of its first filter step, which begin the scan's
    /// (`scan_branch`), and that condition cannot raise an error. One that
    /// can sees every row its scan gives.
    pub(super) vets: bool,
    /// \[EXTENSION\] The count of the scan it reads, if its statement's
    /// progress is watched, which each morsel adds the rows it reads to
    /// (RULES.md D2642).
    pub(super) read: Option<Count>,
}

impl Branch {
    /// \[DESIGN\] (RULES.md D1266) The place among its steps of the
    /// filter its scan was told the conjuncts of, if that filter is the
    /// first step to judge or change the scan's batches, only counting
    /// before it. That is the filter that hears what the scan judged of each
    /// batch (`parallel/batched.rs`).
    pub(super) fn told_filter(&self) -> Option<usize> {
        let first = self.steps.iter().position(|step| !matches!(step, Step::Count(_)))?;
        (self.vets && matches!(self.steps.get(first), Some(Step::Filter(_)))).then_some(first)
    }
}

/// A pipeline, its tables split, and, if each of its morsels is read by
/// batch, how (`parallel/batched.rs`).
pub(super) struct Pipeline {
    pub(super) branches: Vec<Branch>,
    pub(super) batched: Option<super::batched::ByBatch>,
    /// \[DESIGN\] (RULES.md D3989) Of a pipeline of one branch not read
    /// by batch to its end, how its steps before its first index join are,
    /// if they are.
    pub(super) headed: Option<super::batched::ByBatch>,
    /// Of a pipeline over a hash join built in parts, its passes past the
    /// first, whose morsels are numbered on after its own (RULES.md D1240).
    pub(super) passes: Option<Arc<Passes>>,
    /// \[EXTENSION\] Its morsels placed on members of its replica group,
    /// if it spreads (`parallel/remote.rs`, RULES.md D1514).
    pub(super) remote: Option<Arc<super::remote::Remote>>,
}

impl Pipeline {
    /// The stream `plan` split for `tx`'s statement, its hash joins' built
    /// operands built within `limit`. It gives way if a table cannot be split
    /// or an operand outgrows it.
    ///
    /// # Errors
    ///
    /// As building an operand fails.
    pub(super) fn of(plan: &Plan, (db, tx): (&Db, TxId), limit: &Limit) -> Result<Held<Pipeline>> {
        Pipeline::told(plan, (db, tx), limit, &[])
    }

    /// \[DESIGN\] (RULES.md D1063) As `of`, `told` the runtime filters of
    /// the stream's columns a join above the part tells it
    /// (`Told::given_above`), as a grouping run in parallel is told those
    /// of its grouping columns. Their ranges go down to the scans as the
    /// pipeline's own joins' do, and a step right after each scan they
    /// reach judges them whole of each morsel's batches (`above`). No
    /// probe of their join follows in the morsel to drop the rows, so
    /// judging them there spares what reads the pipeline every row they
    /// drop.
    ///
    /// # Errors
    ///
    /// As building an operand fails.
    pub(super) fn told(plan: &Plan, (db, tx): (&Db, TxId), limit: &Limit, told: &[Told]) -> Result<Held<Pipeline>> {
        // [DESIGN] (RULES.md D1605) Of as many rows of its input as make
        // a morsel's work, through its lateral steps.
        let rows = crate::physical::parallel::lateral::work_rows(plan, db.settings.count(EXECUTOR_MORSEL_ROWS).max(1));
        Pipeline::made(plan, (db, tx), (limit, told), Cutting::sized(rows))
    }

    /// As `told`, its tables split as `rows` says (`parallel/cut.rs`).
    ///
    /// # Errors
    ///
    /// As building an operand fails.
    pub(super) fn made(plan: &Plan, (db, tx): (&Db, TxId), (limit, told): (&Limit, &[Told]), rows: Cutting<'_>) -> Result<Held<Pipeline>> {
        let (mut branches, mut passed) = (Vec::new(), None);
        if !branched(plan, (db, tx, rows), (limit, told, &mut passed), &mut branches)? {
            return Ok(Held::GaveWay);
        }
        let batched = super::batched::by_batch(&branches, db);
        let headed = if batched.is_none() { super::batched::headed(&branches, db) } else { None };
        let mut pipeline = Pipeline { branches, batched, headed, passes: None, remote: None };
        if let Some(passed) = passed {
            pipeline.passes = Some(Arc::new(Passes::of(*passed, (db, tx), pipeline.count())));
        }
        Ok(Held::Kept(pipeline))
    }

    /// How many morsels it has, of each pass if it has passes.
    pub(super) fn count(&self) -> usize {
        let one = self.branches.iter().map(|b| b.split.morsels()).sum::<usize>();
        self.passes.as_ref().map_or(one, |p| one.saturating_mul(p.count()))
    }

    /// The split morsel `n` of its first pass is of, and its number there.
    fn split_of(&self, n: usize) -> Option<(&Arc<dyn Split>, usize)> {
        let mut at = n;
        for branch in &self.branches {
            let morsels = branch.split.morsels();
            if at < morsels {
                return Some((&branch.split, at));
            }
            at = at.saturating_sub(morsels);
        }
        None
    }

    /// \[DESIGN\] (RULES.md D1580) The tally of morsel `n`, as its split
    /// keeps it (`Split::tally`).
    pub(super) fn tally(&self, n: usize) -> Option<Tally> {
        let (split, at) = self.split_of(n)?;
        split.tally(at)
    }

    /// \[DESIGN\] (RULES.md D1580) Keeps `tally` as morsel `n`'s, which a
    /// member told beside its rows.
    pub(super) fn tallied(&self, n: usize, tally: Tally) {
        if let Some((split, at)) = self.split_of(n) {
            split.tallied(at, tally);
        }
    }
}

/// Adds to `out` the branch of a scan of `columns` of `table`, filtered by
/// `cond` if given, its conjuncts the engine can judge told it, in morsels of
/// about `rows` rows. It returns whether it could be split. A table of no
/// storage of its own, as a view of the catalog's, is read alone.
fn scan_branch(
    db: &State,
    (table, columns, read): (&QualifiedName, &[usize], &Watch),
    (tx, rows): (TxId, Cutting<'_>),
    (cond, filters): (Option<&Cond>, &[Told]),
    out: &mut Vec<Branch>,
) -> bool {
    let Ok(storage) = db.storage_of(table) else { return false };
    let mut told = cond.and_then(pushed_conjuncts);
    let ranges: Vec<Conjunct> = filters.iter().flat_map(|t| t.filter.range_conjuncts(t.column)).collect();
    if !ranges.is_empty() {
        told.get_or_insert_with(|| Conjunction(Vec::new())).0.extend(ranges);
    }
    let Some(split) = rows.split(storage, (tx, columns, told.as_ref()), out.len()) else { return false };
    let split = super::tallied::tallied(split, db.lock_of(table).ok());
    let scanned = db.catalog.table(table).map(|t| (columns.to_vec(), t.columns.len()));
    // A conjunct that can raise is told no scan, so the filter judges it
    // itself (RULES.md D15).
    let vets = cond.is_some();
    let steps = cond.map(|c| Step::Filter(c.clone())).into_iter().collect();
    out.push(Branch { split, steps, scanned, vets, read: read.counted().cloned() });
    true
}

/// Adds the branch of `plan`, an index scan, to `out`, split into morsels
/// of about `rows` rows, its probe placed with its statement's slots
/// (RULES.md D610), judged by the runtime filters `told`. It returns
/// whether it could be.
fn index_branch(plan: &Plan, (db, tx, rows): (&Db, TxId, Cutting<'_>), told: &[Told], out: &mut Vec<Branch>) -> Result<bool> {
    let Plan::IndexScan { table, index, probe, slots, columns, covering, est, decided, watch, .. } = plan else { return Ok(false) };
    let placed = db.probe(probe, slots)?;
    let scanned = Scanned { table, index, probe: &placed, columns, covering: *covering, decided: decided.as_deref() };
    let Some(split) = rows.index(db, tx, &scanned, (crate::physical::parallel_rows(*est), out.len()))? else { return Ok(false) };
    out.push(Branch { split, steps: judged(told.to_vec()), scanned: None, vets: false, read: watch.counted().cloned() });
    Ok(true)
}

/// Adds the branches of `plan` to `out`, each split into morsels of about
/// `rows` rows, `told` the runtime filters of its rows' columns taken
/// down it. It returns whether each could be, and each built operand held.
fn branched(
    plan: &Plan,
    (db, tx, rows): (&Db, TxId, Cutting<'_>),
    (limit, told, passed): Taking<'_, '_>,
    out: &mut Vec<Branch>,
) -> Result<bool> {
    if let Plan::Append { left, right, .. } = plan {
        return Ok(branched(left, (db, tx, rows), (limit, told, &mut *passed), out)?
            && branched(right, (db, tx, rows), (limit, told, &mut *passed), out)?);
    }
    let (below, here) = taken(plan, told, db);
    let first = out.len();
    let mut after = Vec::new();
    if let Plan::SeqScan { table, columns, watch, .. } = plan {
        let steps = judged(above(&below).chain(here).collect());
        return Ok(scan_branch(db, (table, columns, watch), (tx, rows), (None, &below), out) && stepped(out, first, steps));
    }
    if let Plan::IndexScan { .. } = plan {
        return index_branch(plan, (db, tx, rows), told, out);
    }
    // [DESIGN] (RULES.md D1605) Rows of constants a lateral step reads,
    // cut by their places.
    if let Plan::Values { rows: values, .. } = plan {
        let Ok(values) = constants(values, (db, tx)) else { return Ok(false) };
        let Some(split) = rows.values(&values, out.len()) else { return Ok(false) };
        out.push(Branch { split, steps: Vec::new(), scanned: None, vets: false, read: None });
        return Ok(true);
    }
    // [DESIGN] (RULES.md D1579) A nearest read, the whole of its part.
    if let Plan::Nearest(read) = plan {
        let Some(split) = rows.nearest(db, tx, read, out.len())? else { return Ok(false) };
        out.push(Branch { split, steps: Vec::new(), scanned: None, vets: false, read: None });
        return Ok(true);
    }
    if let Plan::Filter { cond, input, .. } = plan
        && let Plan::SeqScan { table, columns, watch, .. } = input.bare()
    {
        let (scanned, unscanned) = taken(input, &below, db);
        after.extend(judged(above(&scanned).chain(unscanned).chain(here).collect()));
        let cond = settled(cond, (db, tx))?;
        let split = scan_branch(db, (table, columns, watch), (tx, rows), (Some(&cond), &scanned), out);
        return Ok(split && counted_scan(input, out) && stepped(out, first, after));
    }
    let mut filters = below;
    let Some((steps, input)) = step_of(plan, (db, tx), (limit, &mut *passed), &mut filters)? else { return Ok(false) };
    // A member's part judges no runtime filter, as its rows are the
    // morsel's whatever they drop (RULES.md D1509).
    if rows.cut() {
        filters.clear();
    }
    if !branched(input, (db, tx, rows), (limit, &filters, passed), out)? {
        return Ok(false);
    }
    after.extend(steps);
    after.extend(judged(here));
    Ok(stepped(out, first, after))
}

/// What taking a plan's steps reads and adds to. That is the grant its built
/// operands are held in, the runtime filters its scans are told, and the
/// passes of a hash join built in parts, if one was.
type Taking<'a, 't> = (&'a Limit, &'a [Told], &'t mut Option<Box<Passed>>);

/// The steps of `plan`, an operator of a pipeline, and its input. A hash
/// join's built operand held, its runtime filters added to `told` if
/// they are wanted, or built in parts if it outgrows `limit` and no other
/// was, `passed` then its passes, a step keeping a pass's rows before its
/// probe (RULES.md D1240). They are none if the operand gave way.
fn step_of<'a>(
    plan: &'a Plan,
    (db, tx): (&Db, TxId),
    (limit, passed): (&Limit, &mut Option<Box<Passed>>),
    told: &mut Vec<Told>,
) -> Result<Option<(Vec<Step>, &'a Plan)>> {
    let made: (Vec<Step>, &Plan) = if let Plan::Filter { cond, input, .. } = plan {
        (vec![Step::Filter(settled(cond, (db, tx))?)], input)
    } else if let Plan::Project { exprs, input, .. } = plan {
        (vec![Step::Project(exprs.clone())], input)
    } else if let Plan::Counted(c) = plan {
        c.count.opened();
        (vec![Step::Count(Arc::clone(&c.count))], &c.input)
    } else if let Plan::HashJoin { left, right, keys, .. } = plan {
        let Some((mut steps, table)) = joined((right, (keys, None), left), (db, tx), (limit, passed))? else { return Ok(None) };
        if wanted(db) {
            told.extend(table.shared.filters(keys)?);
        }
        steps.push(Step::Probe(table));
        (steps, left)
    } else if let Plan::OuterJoin { left, right, keys, widths, .. } = plan {
        // No filter of its keys goes to its left, every row of which it
        // gives (RULES.md D369). A left row no right row matches takes as
        // many nulls as the right is wide, though the right has no row.
        let Some((mut steps, table)) = joined((right, (keys, Some(widths.1)), left), (db, tx), (limit, passed))? else { return Ok(None) };
        steps.push(Step::Outer(table));
        (steps, left)
    } else if let Plan::Unnest(u) = plan
        && u.lateral.is_some()
    {
        (vec![Step::Lateral(Arc::new(u.with_input(|_| ())))], &u.input)
    } else if let Plan::IndexJoin { left, .. } = plan
        && crate::physical::probes_on_threads(plan)
    {
        (vec![Step::Index(Arc::new(probing(plan)))], &**left)
    } else if let Plan::SemiJoin(s) = plan {
        let Some((mut steps, table)) = joined((&s.right, (&s.keys, None), &s.left), (db, tx), (limit, passed))? else { return Ok(None) };
        // A semi join's left takes its keys' filters, an antijoin's none
        // (RULES.md D369).
        if wanted(db) && !s.anti {
            told.extend(table.shared.filters(&s.keys)?);
        }
        steps.push(Step::Semi(table, Arc::new(SemiOf { anti: s.anti, cond: s.cond.clone(), widths: s.widths })));
        (steps, &s.left)
    } else {
        return Err(broken("a part run in parallel is not a pipeline"));
    };
    Ok(Some(made))
}

/// \[DESIGN\] (RULES.md D3989) The index join `plan` with its left
/// operand taken out, an empty set of rows in its place, as each morsel
/// gives it its left rows itself.
fn probing(plan: &Plan) -> Plan {
    let Plan::IndexJoin { watch, outer, spatial, table, index, method, probe, cond, width, columns, detail, est, cost, located, .. } = plan
    else {
        return plan.clone();
    };
    Plan::IndexJoin {
        watch: watch.clone(),
        outer: outer.clone(),
        spatial: spatial.clone(),
        left: Box::new(Plan::Values { rows: Vec::new(), detail: String::new() }),
        table: table.clone(),
        index: index.clone(),
        method: method.clone(),
        probe: probe.clone(),
        cond: cond.clone(),
        width: *width,
        columns: columns.clone(),
        detail: detail.clone(),
        est: *est,
        cost: *cost,
        located: *located,
    }
}

/// The built operand `right` of a hash join on `keys` probed by `left`,
/// held. It is its table, or built in parts if it outgrows `limit`, no other
/// join of the pipeline was, and `left` can be read again in as many
/// passes as they take (`cost/spill.rs`), `passed` then its passes and the
/// step keeping its first pass's rows before its probe. It is none if it
/// gave way.
fn joined(
    (right, keys, left): (&Plan, (&[JoinKey], Option<usize>), &Plan),
    (db, tx): (&Db, TxId),
    (limit, passed): (&Limit, &mut Option<Box<Passed>>),
) -> Result<Option<(Vec<Step>, Arc<Table>)>> {
    let most = if passed.is_none() { passes_of(left) } else { None };
    Ok(match built_within(right, keys, (db, tx), (limit, most))? {
        Held::GaveWay => None,
        Held::Kept(Built::Whole(table)) => Some((Vec::new(), table)),
        Held::Kept(Built::Passed(made)) => {
            let steps = vec![Step::Kept(Arc::clone(&made.keep))];
            let table = Arc::clone(&made.table);
            *passed = Some(made);
            Some((steps, table))
        }
    })
}

/// \[DESIGN\] (RULES.md D1132) `cond`, a filter of the pipeline, with
/// each scalar subquery that reads nothing of its rows, that every row it
/// judges runs, and that raises no error and no warning
/// (`optimizer::unnesting::quiet`) made the constant it gives, run once
/// here on the statement's thread before any morsel starts, as the
/// planner took the filter for a step of the part on that account
/// (`physical/parallel.rs`). Another subquery is left as it is.
///
/// # Errors
///
/// None a quiet subquery raises, and what running one fails of otherwise.
pub(crate) fn settled(cond: &Cond, (db, tx): (&Db, TxId)) -> Result<Cond> {
    let (runner, none) = (Runner::new(db, tx), Row::new());
    crate::exec::bound_by(cond, &mut |e| {
        if let Expr::Subquery(s, _) = &e
            && crate::optimizer::unnesting::quiet(s, db)
        {
            return eval(&e, &none, &runner).map(Expr::Const);
        }
        Ok(e)
    })
}

/// \[DESIGN\] (RULES.md D1605) `rows`, each expression evaluated once for
/// the statement of `tx`, as a query vector's constructor of its text is,
/// a slot of its kept plan given its value (RULES.md D610).
///
/// # Errors
///
/// The first an expression raises, which the serial plan then raises in
/// its turn.
pub(crate) fn constants(rows: &[Vec<Expr>], (db, tx): (&Db, TxId)) -> Result<Vec<Vec<Expr>>> {
    let (runner, none) = (Runner::new(db, tx), Row::new());
    rows.iter().map(|row| row.iter().map(|e| eval(e, &none, &runner).map(Expr::Const)).collect()).collect()
}

/// Of a branch just added to `out` of the filtered scan `input`, a
/// counted one's rows counted before the filter's step (RULES.md D378).
/// It returns true, as the step is no more than the scan's.
fn counted_scan(input: &Plan, out: &mut [Branch]) -> bool {
    if let (Plan::Counted(c), Some(branch)) = (input, out.last_mut()) {
        c.count.opened();
        branch.steps.insert(0, Step::Count(Arc::clone(&c.count)));
    }
    true
}

/// \[DESIGN\] (RULES.md D1063) Of `told`, filters a scan is told, those
/// a join above the part told it, which a step judges right after the
/// scan.
fn above(told: &[Told]) -> impl Iterator<Item = Told> {
    told.iter().filter(|t| t.above).cloned()
}

/// The step judging `told`, runtime filters stopped at an operator, if
/// any.
fn judged(told: Vec<Told>) -> Vec<Step> {
    if told.is_empty() { Vec::new() } else { vec![Step::Runtime(told)] }
}

/// Adds `steps` to each branch of `out` from `first`, an append's every
/// operand's. It returns whether none passes `MAX_STEPS`.
fn stepped(out: &mut [Branch], first: usize, steps: Vec<Step>) -> bool {
    let last = out.len().saturating_sub(1);
    let mut steps = Some(steps);
    for (at, branch) in out.iter_mut().enumerate().skip(first) {
        let taken = if at == last { steps.take().unwrap_or_default() } else { steps.iter().flatten().map(copied).collect() };
        branch.steps.extend(taken);
        if branch.steps.len() > MAX_STEPS {
            return false;
        }
    }
    true
}

/// A copy of `step`, for another operand of an append.
pub(super) fn copied(step: &Step) -> Step {
    match step {
        Step::Filter(c) => Step::Filter(c.clone()),
        Step::Project(e) => Step::Project(e.clone()),
        Step::Probe(t) => Step::Probe(Arc::clone(t)),
        Step::Outer(t) => Step::Outer(Arc::clone(t)),
        Step::Semi(t, semi) => Step::Semi(Arc::clone(t), Arc::clone(semi)),
        Step::Runtime(told) => Step::Runtime(told.clone()),
        Step::Count(c) => Step::Count(Arc::clone(c)),
        Step::Kept(k) => Step::Kept(Arc::clone(k)),
        Step::Lateral(u) => Step::Lateral(Arc::clone(u)),
        Step::Index(j) => Step::Index(Arc::clone(j)),
    }
}

// Unit tests of a pipeline's runtime filters (RULES.md R-TEST-1, R-TEST-8).
#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Database;
    use crate::physical::JoinKey;
    use crate::value::{ArithOp, CompOp};

    /// The scan of every column of table `t` of schema A, of one column.
    fn scan(t: &str) -> Box<Plan> {
        let table = QualifiedName { auth: "A".into(), ident: t.into() };
        Box::new(Plan::SeqScan {
            watch: Watch::default(),
            table,
            columns: vec![0],
            rows: 0,
            cost: 0.0_f64,
            order: Vec::new(),
            backward: false,
            most: None,
            located: false,
        })
    }

    /// Verifies: [DESIGN] (RULES.md D389, D15) A pipeline's hash join, built
    /// first, tells its probing side its runtime filter, which goes below a
    /// filter that can raise, `1 / K > 0`, as a row it drops joins none and
    /// need not have that filter evaluated; with EXECUTOR.RUNTIME_FILTERS
    /// off, none.
    #[test]
    fn a_probing_side_is_told_the_filters() {
        let db = Database::new();
        db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER) CREATE TABLE U (K INTEGER)").unwrap();
        let a = db.session("A");
        let keys: Vec<String> = (0_i32..2_000_i32).map(|k| format!("({k})")).collect();
        a.run(&format!("INSERT INTO T VALUES {}", keys.join(", "))).unwrap();
        a.run("INSERT INTO U VALUES (100), (105)").unwrap();
        a.commit().unwrap();
        let one = Expr::Const(crate::value::Value::Exact(crate::value::Decimal::new(1, 0)));
        let raising = Cond::Compare(Expr::Arith(Box::new(one.clone()), ArithOp::Div, Box::new(Expr::Column(0))), CompOp::Gt, one);
        let left = Box::new(Plan::Filter { cond: raising, detail: String::new(), est: 0.0_f64, of_read: false, input: scan("T") });
        let join = Plan::HashJoin {
            left,
            right: scan("U"),
            keys: vec![JoinKey { left: 0, right: 0, nulls: false }],
            detail: String::new(),
            est: 0.0_f64,
        };
        let steps_of = || {
            let state = Db::from(db.snapshot().unwrap());
            let Held::Kept(pipeline) = Pipeline::of(&join, (&state, crate::txn::NO_TRANSACTION), &Limit::of(&state)).unwrap() else {
                panic!("gave way")
            };
            pipeline.branches.into_iter().next().unwrap().steps
        };
        let steps = steps_of();
        let at =
            |runtime: bool| steps.iter().position(|s| if runtime { matches!(s, Step::Runtime(_)) } else { matches!(s, Step::Filter(_)) });
        assert!(at(true).is_none_or(|runtime| at(false).is_some_and(|filter| runtime < filter)), "below the filter");
        db.set_setting("EXECUTOR.RUNTIME_FILTERS", &crate::value::Value::Char("OFF".into())).unwrap();
        assert!(matches!(steps_of().as_slice(), [Step::Filter(_), Step::Probe(_)]));
    }

    /// Verifies: [DESIGN] (RULES.md D1132) A filter's quiet scalar subquery is
    /// made its constant as the pipeline is made, before any morsel, and one
    /// that warns is left for each row to run.
    #[test]
    fn a_quiet_subquery_is_bound_before_the_morsels() {
        let db = Database::new();
        db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER NOT NULL, B DECIMAL(10,2) NOT NULL, N DECIMAL(10,2))").unwrap();
        let a = db.session("A");
        a.run("INSERT INTO T VALUES (1, 1.50, NULL), (2, 2.50, 3.00)").unwrap();
        a.commit().unwrap();
        let settled_of = |sql: &str| {
            let (st, optimized) = a.optimized(sql).unwrap();
            let crate::logical::LogicalPlan::Project { input, .. } = optimized else { panic!("a projection") };
            let crate::logical::LogicalPlan::Filter { cond, .. } = *input else { panic!("a filter") };
            format!("{:?}", settled(&cond, (&Db::of(&st), crate::txn::NO_TRANSACTION)).unwrap())
        };
        let bound = settled_of("SELECT K FROM T WHERE B > (SELECT AVG(B) FROM T) OR K < 0");
        assert!(!bound.contains("Subquery") && bound.contains("Const(Exact"), "AVG(B) made its constant: {bound}");
        let left = settled_of("SELECT K FROM T WHERE B > (SELECT AVG(N) FROM T) OR K < 0");
        assert!(left.contains("Subquery"), "a subquery that warns is left: {left}");
    }
}
