//! \[DESIGN\] Where a query runs in parallel (RULES.md D291). The executor
//! runs some parts of a plan by morsels on several threads at once
//! (`exec/parallel.rs`). Each is marked `Parallel` with its degree, as
//! EXPLAIN shows it.
//!
//! A part is a pipeline read as one stream. That is the reads of tables
//! and the filters, projections, hash joins' probes, LEFT joins' probes on
//! their keys alone (RULES.md D1076) and hashed semi joins' and antijoins'
//! probes (RULES.md D1075) over them, and lateral steps (RULES.md D1605). A part may also be an operator that
//! ends a pipeline, over one. Such an operator is a grouping whose set
//! functions keep states that merge, DISTINCT, a sort, window functions of
//! a partitioning, or UNION, EXCEPT and INTERSECT. A filter that cannot
//! raise over such a grouping is a part too, its HAVING condition judged
//! of each group by the part's threads (RULES.md D1073). So is a grouping
//! over such a grouping by some of its grouping columns (RULES.md D1113),
//! or one counting across its partitions (RULES.md D1133, D1219). A
//! grouping or DISTINCT streamed over rows in its keys' order is no part,
//! as its order would be lost among the threads (RULES.md D550).
//!
//! The degree is of the rows the part's tables held as it was planned. It
//! is as many threads as morsels of EXECUTOR.MORSEL_ROWS they hold, up to
//! EXECUTOR.DEGREE, or the workers, EXECUTOR.WORKERS. A node of one
//! thread makes a part of degree 1 only to spread it over members of its
//! replica group, who take the morsels its thread does not
//! (`parallel/single.rs`, RULES.md D1511, D1518). Some parts stay on
//! the statement's thread, their plan unchanged, so they cost nothing more
//! than the walk that finds them.
//!
//! * A part reading fewer rows than EXECUTOR.PARALLEL_MIN_ROWS, as a point
//!   query does.
//! * One that a serial scan by batch of a table kept by column serves
//!   better, while EXECUTOR.BATCHES is on. A sort asked for its first rows
//!   alone is still a part of either store (RULES.md D1241).
//! * A bare COUNT(*) its table's storage counts (RULES.md D351).
//! * A grouping or DISTINCT of so many estimated groups that grouping each
//!   morsel apart barely shrinks it, with the stream it reads
//!   (`parallel/exchange.rs`, RULES.md D355).
//! * A pipeline with an expression a worker cannot evaluate alone, such as
//!   a subquery, a routine, NEXT VALUE FOR or a parameter.
//!
//! The operand a part's hash join builds is a part by its rows alone, of
//! either store, as its morsels are gathered by batch (RULES.md D1051).
//!
//! An index join whose probes a worker makes alone is a step of its left's
//! pipeline (RULES.md D3989), so a grouping, a sort or a projection over
//! it is part of the same part, as over a hash join's probe. An index
//! join over a left operand that is no stream, as a grouping, probes on
//! the threads of the parts its left holds (`parallel/looped.rs`, RULES.md
//! D1114).

mod degree;
mod exchange;
mod inputs;
pub(crate) mod lateral;
mod looped;
mod rounds;
pub(super) mod sides;
mod single;
mod spread;
mod threads;

use std::sync::Arc;

use super::{NodeCount, Plan, Preserved, Seen, SemiMethod};
use crate::db::State;
use crate::logical::{AggCall, Cond, Expr, OuterJoin, SetOp};
use crate::settings::{EXECUTOR_DEGREE, EXECUTOR_MORSEL_ROWS, EXECUTOR_PARALLEL_MIN_ROWS};
use crate::value::Value;
use crate::value::collation::CollationRef;

pub(crate) use self::looped::{PROBE_SHARE, probes_on_threads};
pub use self::spread::Spread;
pub(crate) use self::threads::workers_of;

/// \[DESIGN\] How deep a plan is walked for its parts (RULES.md R-CF-6). It
/// is deeper than any plan the binder makes nests.
const MAX_DEPTH: usize = 1024;

/// \[DESIGN\] A part run in parallel (RULES.md D290). It is `input`, run on
/// up to `degree` threads, or as the executor runs it alone if it gives
/// way.
#[derive(Debug, Clone)]
pub struct Parallel {
    /// The most threads it runs on at once, the statement's own among them.
    pub degree: usize,
    /// The part.
    pub input: Plan,
    /// \[EXTENSION\] How far its pipeline spreads over the other members
    /// of its replica group (`parallel/spread.rs`, RULES.md D1518).
    pub spread: Spread,
}

/// What the settings ask of a statement's parallel parts, and the
/// database whose tables they read.
#[derive(Clone, Copy)]
struct Asked<'a> {
    /// The database.
    db: &'a State,
    /// The statistics of its tables as the statement sees them (RULES.md
    /// D1089).
    seen: &'a Seen,
    /// The most threads a part runs on.
    most: usize,
    /// The rows of a morsel.
    morsel: usize,
    /// The least rows a part reads in parallel.
    least: usize,
    /// \[DESIGN\] (RULES.md D1241) Whether the plan walked is asked for
    /// its first rows alone. It is if it is the input of a FETCH FIRST of a
    /// count, ONLY, which tells a sort under it how many
    /// (`exec/limit/bounded.rs`).
    first: bool,
}

impl<'a> Asked<'a> {
    /// What `db`'s settings ask, of a statement that sees its tables'
    /// statistics as `seen`.
    fn of(db: &'a State, seen: &'a Seen) -> Asked<'a> {
        let workers = workers_of(db);
        let most = match db.settings.count(EXECUTOR_DEGREE) {
            0 => workers,
            n => n.min(workers.max(1)),
        };
        let (morsel, least) = (db.settings.count(EXECUTOR_MORSEL_ROWS).max(1), db.settings.count(EXECUTOR_PARALLEL_MIN_ROWS));
        Asked { db, seen, most, morsel, least, first: false }
    }

    /// It, as the inputs of `plan` are walked. They are asked for their
    /// first rows alone under a FETCH FIRST of a count with no peers. So
    /// are those under what such a limit tells a sort through, a projection
    /// that raises nothing or an analyzed plan's count.
    fn under(self, plan: &Plan) -> Asked<'a> {
        let first = if let Plan::Limit { limit, .. } = plan {
            limit.fetch.as_ref().is_some_and(|f| !f.percent && f.ties.is_none())
        } else if let Plan::Project { exprs, .. } = plan {
            self.first && !exprs.iter().any(Expr::can_raise)
        } else {
            self.first && matches!(plan, Plan::Counted(_))
        };
        Asked { first, ..self }
    }

    /// It, as the plans under a part or a join's operand are walked, none
    /// of them asked for its first rows alone.
    fn rest(self) -> Asked<'a> {
        Asked { first: false, ..self }
    }

    /// The degree of a part reading `rows` rows, by the rule the costs
    /// anticipate (`cost/parallel.rs`, RULES.md D652).
    fn by_rows(self, rows: usize) -> usize {
        super::Degrees { most: self.most, morsel: self.morsel, least: self.least }.degree(rows)
    }

    /// \[DESIGN\] (RULES.md D355) Whether the part `plan` reading `rows`
    /// rows, a grouping or DISTINCT, stays serial whole, its input too, as
    /// its exchange of groups costs what its threads would gain.
    fn kept_whole(self, plan: &Plan, rows: usize) -> bool {
        let degree = self.most.min(rows.div_ceil(self.morsel));
        // Of a grouping over another whose keys hold its own, the pieces
        // exchanged are the first's (RULES.md D1113).
        let grouping = if let Plan::Filter { input, .. } = plan { input } else { plan };
        let exchanged = first_level(grouping).unwrap_or(plan);
        rows >= self.least && exchange::outweighs(self.db, self.seen, exchanged, rows, (self.morsel, degree))
    }
}

/// \[DESIGN\] Whether `plan`, a grouping or DISTINCT, would be a part
/// run in parallel as it is, so a streamed one is not chosen in its place
/// (RULES.md D550).
pub(super) fn runs_parallel(db: &State, seen: &Seen, plan: &Plan) -> bool {
    sides::part_degree(db, seen, plan) > 1
}

/// `plan` with each part worth running in parallel marked so.
pub(crate) fn parallel(db: &State, seen: &Seen, mut plan: Plan) -> Plan {
    let asked = Asked::of(db, seen);
    // [EXTENSION] (RULES.md D1511, D1518) A node of one thread walks the
    // plan too if members may take its parts' morsels.
    if asked.most > 1 || spread::offered(db) {
        walk(asked, &mut plan, 0);
    }
    plan
}

/// \[DESIGN\] (RULES.md D1128) `plan`, that of a subquery run once for
/// its statement, with its parts marked as `parallel` marks a statement's
/// and its chains given predicate transfer (`physical/transfer.rs`), if
/// the run reads every row of it. It does if `all` of them are asked for,
/// or if it reads its input whole before it gives its first row, so no row
/// is read that a run stopping at its first rows would not read. Its
/// statistics are seen as its planning saw them, `seen` (RULES.md D1089).
pub(crate) fn parallel_run((db, seen): (&State, &Seen), plan: Plan, all: bool) -> Plan {
    if all || whole_first(&plan, 0) { super::transferred(db, seen, parallel(db, seen, plan)) } else { plan }
}

/// Whether `plan` reads its input whole before it gives its first row, as
/// a grouping or DISTINCT not streamed, or a sort, does under projections
/// and filters.
fn whole_first(plan: &Plan, depth: usize) -> bool {
    if let Plan::Project { input, .. } | Plan::Filter { input, .. } = plan {
        return depth < MAX_DEPTH && whole_first(input, depth.saturating_add(1));
    }
    matches!(plan, Plan::Aggregate { streamed: false, .. } | Plan::Distinct { streamed: false, .. } | Plan::Sort { .. })
}

/// Marks the parts of `plan`, `depth` below the root.
fn walk(asked: Asked<'_>, plan: &mut Plan, depth: usize) {
    // A bare COUNT(*) its table's storage counts, or MIN and MAX its
    // summaries answer, faster than any split, stays whole (RULES.md D351,
    // D1181).
    if depth >= MAX_DEPTH
        || crate::exec::storage_counted(plan, asked.db).or_else(|| crate::exec::storage_summarized(plan, asked.db)).is_some()
    {
        return;
    }
    let rooted = rooted(plan, Some(asked.db));
    if rooted.is_some_and(|rows| asked.kept_whole(plan, rows)) {
        return;
    }
    let degree = rooted.map_or(1, |rows| asked.degree(plan, rows));
    let single = if degree < 2 { rooted.map_or(Spread::NONE, |rows| asked.single_part(plan, rows)) } else { Spread::NONE };
    let deeper = depth.saturating_add(1);
    if degree < 2 && single.members == 0 {
        return serial(asked, plan, deeper);
    }
    outside(asked.rest(), plan, deeper);
    let input = std::mem::replace(plan, Plan::Values { rows: Vec::new(), detail: String::new() });
    let spread =
        if single.members > 0 { single } else { rooted.map_or(Spread::NONE, |rows| spread::members(asked.db, &input, (rows, degree))) };
    *plan = Plan::Parallel(Box::new(Parallel { degree, input, spread }));
}

/// Marks the parts of the inputs of `plan`, `deeper` below the root, a
/// plan read on the statement's thread alone.
fn serial(asked: Asked<'_>, plan: &mut Plan, deeper: usize) {
    // A limit of few rows over a stream reads too few for workers to
    // share, unless a filter leaves out rows it would read.
    if let Plan::Limit { input, .. } = plan
        && stream_in(input, Some(asked.db)).is_some()
        && !filtered(input)
    {
        return outside(asked.rest(), input, deeper);
    }
    if let Plan::SemiJoin(s) = plan
        && s.method == SemiMethod::BuildLeft
    {
        // Its left is held as a hash join's built operand is
        // (`exec/batch/joined/semi/marked.rs`), by batch whatever its
        // store (RULES.md D1132).
        built(asked.rest(), &mut s.left, deeper);
        return built(asked.rest(), &mut s.right, deeper);
    }
    if looped::looped_left(asked.rest(), plan, deeper) {
        return;
    }
    let below = asked.under(plan);
    plan.each_input(&mut |input| walk(below, input, deeper));
}

/// Marks the parts of the inputs of `plan`, a part, but not its pipelines.
/// These are the parts of a hash join's operand built, of a pipeline's.
fn outside(asked: Asked<'_>, plan: &mut Plan, depth: usize) {
    if depth >= MAX_DEPTH {
        return;
    }
    let deeper = depth.saturating_add(1);
    if let Plan::HashJoin { left, right, .. } = plan {
        outside(asked, left, deeper);
        return built(asked, right, deeper);
    }
    if let Plan::SemiJoin(s) = plan {
        outside(asked, &mut s.left, deeper);
        return built(asked, &mut s.right, deeper);
    }
    if let Plan::OuterJoin { left, right, .. } = plan {
        outside(asked, left, deeper);
        return built(asked, right, deeper);
    }
    plan.each_input(&mut |input| outside(asked, input, deeper));
}

/// \[DESIGN\] (RULES.md D1051, D1070, D1075, D1076) Marks the parts of
/// `plan`, the operand a hash join, a semi join or a LEFT join of a part
/// builds, or the right operand of a semi join that builds its left, whose
/// morsels mark the left's held rows (`exec/batch/joined/semi/marked.rs`).
/// A pipeline is a part by its rows alone, of a table kept by column too.
/// Its morsels are read by batch and gathered into the join's table as
/// vectors (`exec/parallel/probe.rs`), no row made of them. So the reason a
/// scan by batch of such a table stays serial (RULES.md D291) does not hold
/// of it.
fn built(asked: Asked<'_>, plan: &mut Plan, depth: usize) {
    let rows = stream_in(plan, Some(asked.db)).filter(|_| depth < MAX_DEPTH);
    let degree = rows.map_or(1, |rows| asked.by_rows(rows));
    let single = if degree < 2 { rows.map_or(Spread::NONE, |rows| asked.single(plan, rows)) } else { Spread::NONE };
    if degree < 2 && single.members == 0 {
        return walk(asked, plan, depth);
    }
    outside(asked, plan, depth.saturating_add(1));
    let input = std::mem::replace(plan, Plan::Values { rows: Vec::new(), detail: String::new() });
    let spread =
        if single.members > 0 { single } else { rows.map_or(Spread::NONE, |rows| spread::members(asked.db, &input, (rows, degree))) };
    *plan = Plan::Parallel(Box::new(Parallel { degree, input, spread }));
}

/// Whether the stream `plan` has a filter.
fn filtered(plan: &Plan) -> bool {
    if let Plan::Append { left, right, .. } = plan {
        return filtered(left) || filtered(right);
    }
    if let Plan::Project { input, .. } | Plan::HashJoin { left: input, .. } = plan {
        return filtered(input);
    }
    // A semi join or antijoin by an index is a filter (RULES.md D3989).
    if let Plan::IndexJoin { outer, left, .. } = plan {
        return matches!(outer, Preserved::Semi | Preserved::Anti) || filtered(left);
    }
    matches!(plan, Plan::Filter { .. } | Plan::SemiJoin(_)) || lateral::filters(plan)
}

/// \[DESIGN\] (RULES.md D1113, D1133, D1184) The first grouping of
/// `plan`, if `plan` is a grouping over it, with an analyzed plan's count
/// between them or none, that a part runs whole. Neither may have groups
/// of empty grouping sets. Neither may group by a collation but one whose
/// key is the text itself, of both alike (`keyed_alike`). The second's set
/// functions are none DISTINCT nor an inverse distribution function, and
/// calm. The first's states merge.
/// The second groups by some of the first's grouping columns and no
/// others, so the partitions are of those columns alone, each holds every
/// group of the first that one of the second takes, and its thread makes
/// the second's groups too, as DISTINCT_AGGREGATES makes such pairs
/// (RULES.md D340). Or it crosses them (`crosses`).
pub(crate) fn first_level(plan: &Plan) -> Option<&Plan> {
    let Plan::Aggregate { groups, collations, aggs, seeds, input, streamed: false, .. } = plan else { return None };
    let (steps, below) = between(input, 0);
    let first = if let Plan::Counted(c) = below { &c.input } else { below };
    let Plan::Aggregate { groups: keys, collations: by, aggs: parts, seeds: seeded, streamed: false, .. } = first else { return None };
    let within = steps.is_empty() && !groups.is_empty() && groups.iter().all(|&g| g < keys.len());
    let unseeded = seeds.is_empty() && seeded.is_empty();
    let calm_parts = |a: &AggCall| a.arg.as_ref().is_none_or(calm) && a.filter.as_ref().is_none_or(calm_cond);
    let whole = aggs.iter().all(|a| !a.distinct && a.distribution.is_none() && calm_parts(a));
    let calm_steps = steps.iter().all(|exprs| exprs.iter().all(calm));
    let joined = (within && keyed_alike(groups, collations, by)) || (crosses(plan) && calm_steps && keyed_alike(&[], collations, by));
    (joined && unseeded && whole && mergeable(parts)).then_some(first)
}

/// [ISO/IEC 9075-2:2023 §4.3.2] (RULES.md D1184) Whether the groupings of
/// a pair, the second by `collations` and the first by `by`, key their
/// groups so that a part makes both. Each column of either is by no
/// collation, or by one of NO PAD that orders strings as their octets do,
/// whose strings a table hashes and compares in place (RULES.md D1183).
/// Each of `groups`, the second's columns among the first's, is by the
/// same of both. A partition's groups of the first are split by the
/// first's keys of those columns, so two groups one group of the second
/// takes share a partition only if the first tells apart no strings the
/// second holds equal.
fn keyed_alike(groups: &[usize], collations: &[Option<CollationRef>], by: &[Option<CollationRef>]) -> bool {
    let unpadded = |c: Option<&Option<CollationRef>>| c.and_then(Option::as_ref).map_or(Some(false), |c| c.is_octets().then_some(true));
    let each = collations.iter().chain(by).all(|c| unpadded(Some(c)).is_some());
    each && groups.iter().enumerate().all(|(at, &g)| unpadded(collations.get(at)) == unpadded(by.get(g)))
}

/// \[DESIGN\] (RULES.md D1133, D1219) Whether `plan`, a grouping over
/// another, crosses the first's partitions. It does if its set functions
/// are COUNT alone, and it groups by no column, its one group taking groups
/// of every partition, or a projection lies between them, or it groups by a
/// column other than the first's grouping columns. Its
/// partitions are then the first's, by its whole key, each partition's
/// thread groups its own groups of the first again, and the statement's
/// thread merges each group's counts of the partitions, of no more groups
/// than the second's of each. A count is the same whatever order its
/// rows are counted in, so the merge gives what the serial grouping gives.
pub(crate) fn crosses(plan: &Plan) -> bool {
    let Plan::Aggregate { groups, aggs, input, .. } = plan else { return false };
    let (steps, below) = between(input, 0);
    let first = if let Plan::Counted(c) = below { &c.input } else { below };
    let Plan::Aggregate { groups: keys, .. } = first else { return false };
    let counts = aggs.iter().all(|a| a.func.0.columnar().is_some_and(|c| c.0 == crate::functions::ColumnarKind::Count));
    let within = steps.is_empty() && groups.iter().all(|g| *g < keys.len());
    counts && (groups.is_empty() || !within)
}

/// The projections of `plan`'s rows down from it, the nearest first, an
/// analyzed plan's count of each passed (RULES.md D1116), and the
/// operator under them, `depth` down. Past `MAX_DEPTH` no more are taken.
pub(crate) fn between(plan: &Plan, depth: usize) -> (Vec<&[Expr]>, &Plan) {
    let Plan::Project { exprs, input, .. } = uncounted(plan) else { return (Vec::new(), plan) };
    if depth >= MAX_DEPTH {
        return (Vec::new(), plan);
    }
    let (mut steps, below) = between(input, depth.saturating_add(1));
    steps.insert(0, exprs);
    (steps, below)
}

/// \[EXTENSION\] (RULES.md D378, D1116) The counts of an analyzed plan's
/// projections that `between` passes down from `plan`, the nearest last.
pub(crate) fn counted_between(plan: &Plan, depth: usize) -> Vec<Arc<NodeCount>> {
    let Plan::Project { input, .. } = uncounted(plan) else { return Vec::new() };
    if depth >= MAX_DEPTH {
        return Vec::new();
    }
    let mut counts = counted_between(input, depth.saturating_add(1));
    if let Plan::Counted(c) = plan {
        counts.push(Arc::clone(&c.count));
    }
    counts
}

/// The operator `plan` is, an analyzed plan's count of it passed.
fn uncounted(plan: &Plan) -> &Plan {
    if let Plan::Counted(c) = plan { &c.input } else { plan }
}

/// The rows a part rooted at `plan` reads, if it is one, its filters'
/// subqueries judged of `db`'s tables if given (`stream_in`).
fn rooted(plan: &Plan, db: Option<&State>) -> Option<usize> {
    if let Some(first) = first_level(plan) {
        // The first's input is the part's pipeline (RULES.md D1219). A
        // first that is itself over a grouping, as the second of three,
        // has none, so the three are no part, and the lower two are
        // walked for one.
        let Plan::Aggregate { input, .. } = first else { return None };
        return stream_in(input, db);
    }
    // A streamed grouping or DISTINCT reads its input in order, a group
    // at a time, which no morsel's table of groups does (RULES.md D550).
    if let Plan::Aggregate { aggs, input, streamed: false, .. } = plan {
        return mergeable(aggs).then(|| stream_in(input, db)).flatten();
    }
    if let Plan::Distinct { input, streamed: false, .. } = plan {
        return stream_in(input, db);
    }
    // [DESIGN] (RULES.md D1579) A nearest read its index cuts into parts,
    // of the rows its table held, or a graph's of its walk's candidates (D1584).
    if let Plan::Nearest(read) = plan {
        let calm_read = calm(&read.measure) && read.condition.as_ref().is_none_or(calm_cond);
        if !calm_read || read.located || read.cut.is_none() {
            return None;
        }
        let walked = (read.cut == Some(crate::index::WALK_ORDER)).then(|| db.and_then(|db| spread::walk_of(db, read)));
        return walked.map_or(Some(rows_of(read.rows)), |walk| walk.map(|walk| walk.given));
    }
    // A HAVING condition over a grouping that is a part is judged of each
    // group by the part's threads, one that can raise too, as the order
    // it is judged in is implementation-dependent (RULES.md D1073, D15).
    if let Plan::Filter { cond, input, .. } = plan
        && matches!(**input, Plan::Aggregate { streamed: false, .. })
    {
        return calm_cond(cond).then(|| rooted(input, db)).flatten();
    }
    if let Plan::Sort { input, .. } = plan {
        return stream_in(input, db);
    }
    if let Plan::Window { window, .. } = plan {
        let Plan::Sort { input, most: None, .. } = &window.input else { return None };
        let calm_calls = window.exprs().all(calm) && window.conds().all(calm_cond);
        return (calm_calls && !window.partition.is_empty()).then(|| stream_in(input, db)).flatten();
    }
    if let Plan::SetOp { op: SetOp::Except | SetOp::Intersect, left, right, .. } = plan {
        return Some(stream_in(left, db)?.saturating_add(stream_in(right, db)?));
    }
    stream_in(plan, db)
}

/// The rows the stream `plan` reads, if it is one. A stream is a pipeline,
/// its rows in their order, morsel by morsel.
pub(crate) fn stream(plan: &Plan) -> Option<usize> {
    stream_in(plan, None)
}

/// As `stream`, a filter whose scalar subqueries are bound before the
/// part's morsels start taken as a step of it, if `db` is given to judge
/// them of (`bound_calm`).
fn stream_in(plan: &Plan, db: Option<&State>) -> Option<usize> {
    if let Plan::SeqScan { order, located, rows, .. } = plan {
        return (order.is_empty() && !located).then_some(*rows);
    }
    // [DESIGN] (RULES.md D1570) Of a probe its index's method cuts, a
    // function's call and an XML query among them, and a conjunct it
    // decides of each entry (RULES.md D85). A probe the method never cuts,
    // an XML query the index answers from its entries among them
    // (`exec/answered.rs`), is read whole.
    if let Plan::IndexScan { reverse: false, located: false, method, probe, est, .. } = plan {
        return crate::index::scan_cut_order(method, probe).is_some().then(|| rows_of(*est));
    }
    if let Plan::Filter { cond, input, .. } = plan {
        let calm = calm_cond(cond) || db.is_some_and(|db| bound_calm(cond, db));
        return calm.then(|| stream_in(input, db)).flatten();
    }
    if let Plan::Project { exprs, input, .. } = plan {
        return exprs.iter().all(calm).then(|| stream_in(input, db)).flatten();
    }
    if let Plan::HashJoin { left, .. } = plan {
        return stream_in(left, db);
    }
    // [DESIGN] (RULES.md D3989) An index join whose probes a worker makes
    // alone is a step of its left's pipeline, so what reads its rows runs
    // on the part's threads too.
    if let Plan::IndexJoin { left, .. } = plan {
        return looped::probes_on_threads(plan).then(|| stream_in(left, db)).flatten();
    }
    // A LEFT join's probe on its keys alone is a step of its left's
    // pipeline (RULES.md D1076).
    if let Plan::OuterJoin { kind: OuterJoin::Left, left, keys, cond: None, .. } = plan {
        return (!keys.is_empty()).then(|| stream_in(left, db)).flatten();
    }
    // A hashed semi join's or antijoin's probe is a step of its left's
    // pipeline (RULES.md D1075).
    if let Plan::SemiJoin(s) = plan {
        return (s.method == SemiMethod::Hash && s.cond.as_ref().is_none_or(calm_cond)).then(|| stream_in(&s.left, db)).flatten();
    }
    if let Plan::Unnest(u) = plan {
        return lateral::stream(u, db);
    }
    let Plan::Append { left, right, .. } = plan else { return None };
    Some(stream_in(left, db)?.saturating_add(stream_in(right, db)?))
}

/// \[DESIGN\] Whether the part `plan` reads a table kept by column with
/// nothing a serial scan by batch leaves to rows, such as a hash join's
/// probe or window functions. That scan, making no row, outruns workers
/// that make each (RULES.md D291). A grouping or DISTINCT is not one. Each
/// morsel of frozen groups is read by batch and grouped in a table of its
/// own as the serial grouping reads and groups them (RULES.md D358).
fn by_batch(db: &State, plan: &Plan) -> bool {
    if let Plan::Aggregate { .. } | Plan::Distinct { .. } = plan {
        return false;
    }
    if let Plan::Sort { input, .. } = plan {
        return by_batch(db, input);
    }
    if let Plan::Filter { input, .. } | Plan::Project { input, .. } = plan {
        return by_batch(db, input);
    }
    if let Plan::SetOp { left, right, .. } | Plan::Append { left, right, .. } = plan {
        return by_batch(db, left) || by_batch(db, right);
    }
    let Plan::SeqScan { table, .. } = plan else { return false };
    db.storage_of(table).is_ok_and(|s| s.keeps_columns())
}

/// The rows of an estimate `est`, as a count.
pub(crate) fn rows_of(est: f64) -> usize {
    // No float converts to an integer without a cast (R-NUM-2).
    crate::spatial::curves::linearize::count(est, usize::MAX >> 1)
}

/// Whether a grouping of `aggs` merges states made apart. Each set
/// function's argument and filter must be calm, none DISTINCT nor an
/// inverse distribution function, and each must keep a state it writes.
fn mergeable(aggs: &[AggCall]) -> bool {
    aggs.iter().all(|a| {
        let calm_parts = a.arg.as_ref().is_none_or(calm) && a.filter.as_ref().is_none_or(calm_cond);
        let writes = a.func.0.accumulator(a.result.clone()).write_state(&mut Vec::new());
        calm_parts && !a.distinct && a.distribution.is_none() && writes
    })
}

/// Whether a worker evaluates `e` alone. It does if `e` reads no subquery,
/// invokes no routine, takes no sequence's value and holds no parameter's.
fn calm(e: &Expr) -> bool {
    let own = match e {
        Expr::Subquery(..) | Expr::Invoked(_) | Expr::NextValue(_) | Expr::Outer(..) | Expr::Dynamic(_) | Expr::Domain(..) => false,
        Expr::Case(whens, _) => whens.iter().all(|(c, _)| calm_cond(c)),
        Expr::Truth(c) => calm_cond(c),
        Expr::Column(_)
        | Expr::Const(_)
        | Expr::Neg(_)
        | Expr::Arith(..)
        | Expr::Call(..)
        | Expr::Cast(..)
        | Expr::SortKey(..)
        | Expr::Warned(..) => true,
    };
    let mut children = true;
    e.for_each_child(&mut |child| children = children && calm(child));
    own && children
}

/// Whether a worker evaluates `c` alone, as `calm` says of expressions.
pub(crate) fn calm_cond(c: &Cond) -> bool {
    let mut all = c.subqueries().is_empty();
    c.for_each_expr(&mut |e| all = all && calm(e));
    all
}

/// \[DESIGN\] (RULES.md D1132) Whether a worker evaluates `c` alone once
/// its scalar subqueries that read nothing of its rows, and that every
/// row it judges runs, are made constants on the statement's thread
/// before the part's morsels start (`exec/parallel/pipeline.rs`). Each
/// such subquery raises no error and no warning, as `quiet` judges it of
/// `db`'s tables. So running it there is seen by nothing but its value,
/// and with them made constants `c` is calm.
fn bound_calm(c: &Cond, db: &State) -> bool {
    let mut quiet = true;
    let mut placed = |e: Expr| {
        let silent = if let Expr::Subquery(s, _) = &e { crate::optimizer::unnesting::quiet(s, db) } else { false };
        quiet = quiet && silent;
        Ok(if silent { Expr::Const(Value::Null) } else { e })
    };
    crate::exec::bound_by(c, &mut placed).is_ok_and(|bound| quiet && calm_cond(&bound))
}

// Unit tests of the parts a plan runs in parallel (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
