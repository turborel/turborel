//! \[DESIGN\] (RULES.md D550) Whether a grouping or DISTINCT is streamed or
//! hashed. A streamed one is made of rows in the order of its keys, a group
//! at a time, nothing held (`exec/group/streamed.rs`). A hashed one holds
//! its groups in a table. The
//! keys may be asked of its input in any order of its columns, and any
//! direction, as rows alike in every key come together in each.
//!
//! A grouping whose input gives the order asked of it, a sort or an
//! ordered read below, streams. Under an ORDER BY of its keys, the input
//! not in their order, it is streamed over a sort of its rows when that
//! costs less than hashing them and sorting the groups, each form priced
//! as it would run, a part's work shared by its threads (RULES.md D1278).
//! Of no order asked, it is streamed over a read of its one table in an
//! order the table keeps or an index gives. That is done when the read and
//! a comparison of each row cost less than the cheapest read and a hashed
//! grouping, and the grouping would not run in parallel, as a hashed one
//! may (RULES.md D290). A
//! grouping by a collation, which compares its values' sort keys, not
//! their order, one making groups before any row, one by no column, and one
//! of a set function DISTINCT or of an inverse distribution is hashed.

use super::cost::HASH_ROW;
use super::cost::parallel::PART_START;
use super::cost::spill::grouped_spilled;
use super::indexed::access_cost;
use super::parallel::sides;
use super::robust::least_regret;
use super::{Built, PhysicalPlanner, Plan};
use crate::catalog::QualifiedName;
use crate::logical::{AggCall, Expr, LogicalPlan, SortKey, render_keys};
use crate::settings::{OFF, STREAMED_GROUPING};
use crate::storage::cost_of;
use crate::value::collation::CollationRef;

/// \[DESIGN\] The cost of a group a hashed grouping makes, beside hashing
/// its rows, in rows of a scan. Its key is copied into the table and its
/// set functions' states made, about as much as reading a row.
const GROUP_MADE: f64 = 1.0;
/// \[DESIGN\] The bytes of a group a hashed grouping holds for each of its
/// columns, a key's or a set function's. That is a value and its share of
/// the table's slots, as `exec/group.rs` counts a state (`STATE_BYTES`).
const COLUMN_BYTES: f64 = 64.0;

/// A grouping's or DISTINCT's keys and size, as its choice is made.
#[derive(Clone, Copy)]
pub(super) struct Grouping<'a> {
    /// Its input.
    pub(super) input: &'a LogicalPlan,
    /// The columns of its input it groups by.
    pub(super) keys: &'a [usize],
    /// The columns of its input it reads, if a filter below may be told
    /// them (`build_input`).
    pub(super) reads: Option<&'a [usize]>,
    /// Its estimated groups.
    pub(super) groups: f64,
    /// The columns of each group it holds, its keys and its set functions.
    pub(super) width: usize,
    /// Whether it may be streamed at all (`streamable`).
    pub(super) streamable: bool,
}

/// \[DESIGN\] (RULES.md D1278) How a form of a grouping would run. It holds
/// how many times faster its part's threads make the work they share than
/// one thread does, and what starting them costs, in rows of a scan
/// (`cost/parallel.rs`, RULES.md D652).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Run {
    faster: f64,
    start: f64,
}

impl Run {
    /// On the statement's thread alone.
    pub(super) const ALONE: Run = Run { faster: 1.0_f64, start: 0.0_f64 };

    /// As a part on `degree` threads, each past the first gaining `gain`
    /// of what one does. Of one thread it is alone.
    pub(super) fn shared(degree: usize, gain: f64) -> Run {
        if degree <= 1 {
            return Run::ALONE;
        }
        Run { faster: 1.0_f64 + (cost_of(degree) - 1.0_f64) * gain.clamp(0.0, 1.0), start: PART_START }
    }

    /// What `work` costs run so.
    fn cost(self, work: f64) -> f64 {
        work / self.faster + self.start
    }
}

/// Whether a grouping by `collations`, of `seeds`, computing `aggs`, may
/// be streamed. It may if none of its columns is grouped by a collation, no
/// group is made before any row, and none of its set functions is DISTINCT
/// or an inverse distribution function.
pub(super) fn streamable(collations: &[Option<CollationRef>], seeds: usize, aggs: &[AggCall]) -> bool {
    let alone = aggs.iter().any(|a| a.distinct || a.distribution.is_some());
    collations.iter().all(Option::is_none) && seeds == 0 && !alone
}

impl PhysicalPlanner<'_> {
    /// The input of the grouping `g` and whether the grouping is streamed,
    /// asked `inner`, its columns' order, if any, as `make` makes it of
    /// them and whether the plan gives `inner`'s order.
    pub(super) fn grouped(&self, g: Grouping<'_>, inner: &[SortKey], make: impl Fn(Plan, bool) -> Plan) -> Built {
        let streams = g.streamable && !g.keys.is_empty() && self.db.settings.word(STREAMED_GROUPING) != OFF;
        // A row goal passes to an input read in the keys' order, each group
        // taking its share of its rows. One hashed reads them all
        // (`goals.rs`).
        let every = !inner.is_empty() && g.keys.iter().all(|&k| inner.iter().any(|i| i.column == k));
        let goal = if streams && every { self.divided(|| g.groups / self.card(g.input).rows.max(1.0_f64)) } else { self.whole() };
        let b = goal.grouped_input(g, inner);
        // An input that does not give the order is read whole, by a sort
        // or a hashed grouping, so it is planned with no goal (RULES.md
        // D1218).
        let b = if b.ordered || goal.first.is_none() { b } else { self.whole().grouped_input(g, inner) };
        if !streams {
            return Built { ordered: !inner.is_empty() && b.ordered, plan: make(b.plan, false) };
        }
        if !inner.is_empty() {
            return self.asked_order(g, inner, b, make);
        }
        let cheapest = access_cost(&b.plan);
        let hashed = make(b.plan, false);
        if self.first.is_none() && self.estimating(|est| super::parallel::runs_parallel(self.db, est.seen(), &hashed)) {
            return Built::unordered(hashed);
        }
        let Some(order) = self.free_order(g.input, g.keys) else { return Built::unordered(hashed) };
        let read = self.divided(|| g.groups / self.card(g.input).rows.max(1.0_f64)).grouped_input(g, &order);
        let cheaper = read.ordered && self.ordered_cheaper(g, (access_cost(&read.plan), cheapest));
        Built::unordered(if cheaper { make(read.plan, true) } else { hashed })
    }

    /// The input of `g`, asked `order`.
    fn grouped_input(&self, g: Grouping<'_>, order: &[SortKey]) -> Built {
        match g.reads {
            Some(reads) => self.build_input(g.input, order, reads),
            None => self.build(g.input, order),
        }
    }

    /// The grouping `g` of `b`, its input asked `inner`. It is streamed if
    /// `b` gives that order and it is of every key. Else it is hashed as it
    /// is, or streamed over a sort of its keys, `inner`'s first, if that
    /// costs less than hashing and sorting the groups.
    fn asked_order(&self, g: Grouping<'_>, inner: &[SortKey], b: Built, make: impl Fn(Plan, bool) -> Plan) -> Built {
        let every = g.keys.iter().all(|&k| inner.iter().any(|i| i.column == k));
        if b.ordered {
            return Built { plan: make(b.plan, every), ordered: true };
        }
        let (hashed, runs) = self.forms(&b.plan, &make);
        if !self.sorts_first(g, &b.plan, runs) {
            return Built::unordered(hashed.unwrap_or_else(|| make(b.plan, false)));
        }
        let mut keys = inner.to_vec();
        keys.extend(g.keys.iter().filter(|&&k| !inner.iter().any(|i| i.column == k)).map(|&k| SortKey::ascending(k)));
        let detail = self.described(g.input, |names| render_keys(&keys, names));
        let sorted = Plan::Sort { watch: crate::physical::Watch::default(), keys, detail, input: Box::new(b.plan), most: None };
        Built { plan: make(sorted, true), ordered: true }
    }

    /// \[DESIGN\] (RULES.md D1278) How a sort of the rows of `input` and
    /// the hashed grouping of them would each run, by the marking pass's
    /// rule (`parallel/sides.rs`), and that grouping, which `make` makes
    /// to ask the rule of it. Of an input no part could read on more
    /// threads than one, by its rows, both run alone and none is made, so
    /// a statement of few rows is planned with no plan copied.
    fn forms(&self, input: &Plan, make: &impl Fn(Plan, bool) -> Plan) -> (Option<Plan>, (Run, Run)) {
        self.estimating(|est| {
            let (db, seen) = (self.db, est.seen());
            if !sides::shares(db, seen, input) {
                return (None, (Run::ALONE, Run::ALONE));
            }
            let hashed = make(input.clone(), false);
            let gain = sides::stream_gain(db, input);
            let sort = Run::shared(sides::sort_degree(db, seen, input), gain);
            let hash = Run::shared(sides::part_degree(db, seen, &hashed), gain);
            (Some(hashed), (sort, hash))
        })
    }

    /// Whether sorting the input of `g`, built as `input`, and streaming
    /// it costs less than hashing it and sorting its groups, the sort run
    /// as `sort` and the hashed grouping as `hash`. The rows weighed are
    /// those the plan built is estimated to give (RULES.md D1208), the
    /// count its joins were chosen by. The logical input's count is taken
    /// only of a plan that carries none. The groups weighed are those rows'
    /// (RULES.md D1278), no more than the estimator counts of that many
    /// rows, nor than it counted of the logical input. Each form is priced
    /// as it would run. What a part's threads share costs its share of them
    /// and their start. That is the sort of the rows, or their hashing and
    /// the making of their groups. What the statement's thread does after
    /// costs it whole. That is comparing the sorted rows as they stream, or
    /// sorting the groups.
    ///
    /// The form taken is the one of least regret (`robust.rs`, RULES.md
    /// D386) between the groups estimated and those over
    /// PLANNER.ESTIMATE_MARGIN, at least one. A count of groups errs high,
    /// the values of several columns or of an expression taken as
    /// independent of each other and of the rows, and it is the sort of
    /// the rows that fewer groups make no cheaper, where the hashed
    /// grouping costs less the fewer it makes. Of equal regret the hashed
    /// grouping is taken.
    fn sorts_first(&self, g: Grouping<'_>, input: &Plan, (sort, hash): (Run, Run)) -> bool {
        let w = self.weights();
        let n = input.est().unwrap_or_else(|| self.card(g.input).rows);
        let groups = g.groups.min(self.estimating(|est| est.groups_of(g.input, g.keys, n)));
        let few = (groups / w.estimate_margin.max(1.0_f64)).max(groups.min(1.0_f64));
        let hashed = |made: f64| hash.cost(self.hashed_cost(n, Grouping { groups: made, ..g })) + w.sort(made);
        let sorted = sort.cost(w.sort(n)) + n * w.sort_compare;
        least_regret([(false, (hashed(groups), hashed(few))), (true, (sorted, sorted))].into_iter()) == Some(true)
    }

    /// What hashing `n` rows into the groups of `g` costs. Each row is
    /// hashed, each group made, and, past its grant, each row partitioned,
    /// written and read back (`cost/spill.rs`, RULES.md D651).
    fn hashed_cost(&self, n: f64, g: Grouping<'_>) -> f64 {
        let bytes = cost_of(g.width.max(1)) * COLUMN_BYTES;
        let spilled = grouped_spilled((g.groups, bytes), n, self.weights().grant_bytes);
        n * HASH_ROW + g.groups * GROUP_MADE + spilled
    }

    /// Whether a read of the input of `g` in its keys' order, of cost
    /// `ordered`, streamed, costs less than the cheapest read, of cost
    /// `cheapest`, hashed. Of reads whose costs are unknown it does not.
    fn ordered_cheaper(&self, g: Grouping<'_>, (ordered, cheapest): (Option<f64>, Option<f64>)) -> bool {
        let (Some(read), Some(cheapest)) = (ordered, cheapest) else { return false };
        let n = self.card(g.input).rows;
        // Under a row goal, the rows of the groups asked alone are read
        // and compared (`goals.rs`).
        let compared = self.first.map_or(n, |f| (cost_of(f) * n / g.groups.max(1.0_f64)).min(n));
        read + compared * self.weights().sort_compare < cheapest + self.hashed_cost(n, g)
    }

    /// An order of the columns `keys` of `input`, a read of one table,
    /// that the table keeps its rows in or an index of it gives, each
    /// ascending, if one of them does.
    fn free_order(&self, input: &LogicalPlan, keys: &[usize]) -> Option<Vec<SortKey>> {
        let (table, columns) = table_columns(input, keys, 0)?;
        let of_table = |order: &[usize]| -> Option<Vec<SortKey>> {
            let leading = order.get(..columns.len())?;
            let mapped = leading.iter().map(|t| columns.iter().position(|c| c == t).and_then(|at| keys.get(at)));
            mapped.map(|k| k.map(|&k| SortKey::ascending(k))).collect()
        };
        if let Some(order) = self.db.storage_of(table).ok().and_then(|s| of_table(&s.ordered_by())) {
            return Some(order);
        }
        let ordered = |ix: &&crate::catalog::IndexDesc| self.db.methods.get(&ix.method).is_some_and(|m| m.ordered()) && !ix.is_collated();
        self.db.catalog.indexes(table).into_iter().filter(ordered).find_map(|ix| of_table(&ix.columns))
    }
}

/// \[DESIGN\] How many projections and filters `table_columns` looks
/// through to a table's read (RULES.md R-CF-6). It is more than a query's
/// select list and WHERE clause put over it.
const MAX_READ_DEPTH: usize = 8;

/// The table `plan` reads, if it is a read of one table, filtered or
/// projected to columns, and the columns of it `columns` of `plan` are,
/// `depth` levels below the grouping.
fn table_columns<'p>(plan: &'p LogicalPlan, columns: &[usize], depth: usize) -> Option<(&'p QualifiedName, Vec<usize>)> {
    if depth > MAX_READ_DEPTH {
        return None;
    }
    match plan {
        LogicalPlan::Scan { table, .. } => Some((table, columns.to_vec())),
        LogicalPlan::Filter { input, .. } => table_columns(input, columns, depth.saturating_add(1)),
        LogicalPlan::Project { exprs, input } => {
            let of = |&c: &usize| if let Some(Expr::Column(at)) = exprs.get(c) { Some(*at) } else { None };
            let below: Vec<usize> = columns.iter().map(of).collect::<Option<_>>()?;
            table_columns(input, &below, depth.saturating_add(1))
        }
        LogicalPlan::OuterJoin { .. }
        | LogicalPlan::SemiJoin { .. }
        | LogicalPlan::MarkJoin(_)
        | LogicalPlan::Product { .. }
        | LogicalPlan::Aggregate { .. }
        | LogicalPlan::Distinct { .. }
        | LogicalPlan::SetOp { .. }
        | LogicalPlan::System { .. }
        | LogicalPlan::Values { .. }
        | LogicalPlan::Sort { .. }
        | LogicalPlan::Limit { .. }
        | LogicalPlan::Recursive { .. }
        | LogicalPlan::WorkTable { .. }
        | LogicalPlan::Transition { .. }
        | LogicalPlan::Unnest(_)
        | LogicalPlan::Window(_)
        | LogicalPlan::Recognize(_)
        | LogicalPlan::Polymorphic(_) => None,
    }
}

// Unit tests of which groupings may be streamed (RULES.md R-TEST-1, R-TEST-8).
#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::collation::{CASE_INSENSITIVE, Pad, builtin};

    /// Verifies: [DESIGN] RULES.md D550. A grouping by a collation, one of
    /// groups made before any row, and one of a DISTINCT set function is
    /// hashed. One of none of them may be streamed.
    ///
    /// MC/DC of `collations.iter().all(..) && seeds == 0 && !alone` is
    /// shown by each condition alone false against all true.
    #[test]
    fn a_collation_seeds_or_a_distinct_function_keep_a_grouping_hashed() {
        let db = crate::db::State::with_builtins(Box::new(crate::catalog::MemoryCatalog::default()));
        let collation = builtin().into_iter().find(|c| c.name() == CASE_INSENSITIVE).unwrap();
        let collated = [None, Some(CollationRef { collation, pad: Pad::Space })];
        let func = db.functions.aggregate("COUNT").unwrap();
        let result = func.0.result_type(None).unwrap();
        let count = AggCall { func, arg: None, distinct: false, filter: None, distribution: None, result, label: "COUNT(*)".into() };
        let distinct = AggCall { distinct: true, ..count.clone() };
        assert!(streamable(&[None, None], 0, std::slice::from_ref(&count)));
        assert!(!streamable(&collated, 0, std::slice::from_ref(&count)));
        assert!(!streamable(&[None], 1, std::slice::from_ref(&count)));
        assert!(!streamable(&[None], 0, &[distinct]));
    }

    /// Verifies: [DESIGN] RULES.md D1208, D550. Sorting a grouping's input
    /// first is weighed by the rows the plan built is estimated to give.
    /// Of an input of three rows as written, each a group, a plan of three
    /// rows is sorted first. A plan of thirty thousand rows over the same
    /// logical input is hashed and its groups sorted, as the logical
    /// count alone would not have it.
    ///
    /// Regression test. The choice once read the count of the logical
    /// input, and a grouping over joins enumerated by another count was
    /// streamed over a sort of every joined row.
    #[test]
    fn a_sort_first_is_weighed_by_the_rows_of_the_plan_built() {
        let db = crate::db::State::with_builtins(Box::new(crate::catalog::MemoryCatalog::default()));
        let planner = PhysicalPlanner::new(&db);
        let row = || vec![Expr::Const(crate::value::Value::Null)];
        let input = LogicalPlan::Values { rows: vec![row(), row(), row()], types: vec![crate::value::DataType::Boolean] };
        let g = Grouping { input: &input, keys: &[0], reads: None, groups: 3.0_f64, width: 2, streamable: true };
        let few = Plan::Values { rows: vec![Vec::new(), Vec::new(), Vec::new()], detail: String::new() };
        let cond = crate::logical::Cond::Const(crate::logical::Truth::True);
        let many = Plan::Filter { cond, detail: String::new(), est: 30_000.0_f64, of_read: false, input: Box::new(few.clone()) };
        let alone = (Run::ALONE, Run::ALONE);
        assert!(planner.sorts_first(g, &few, alone));
        assert!(!planner.sorts_first(g, &many, alone));
    }

    /// A plan estimated to give `est` rows.
    fn built(est: f64) -> Plan {
        let cond = crate::logical::Cond::Const(crate::logical::Truth::True);
        let input = Box::new(Plan::Values { rows: Vec::new(), detail: String::new() });
        Plan::Filter { cond, detail: String::new(), est, of_read: false, input }
    }

    /// Verifies: [DESIGN] RULES.md D1278, D1208, D386, D550. Sorting a
    /// grouping's input first is weighed with each form priced as it would
    /// run, by the groups of the rows built, and by least regret. The
    /// logical input has forty thousand values and was counted to fall
    /// into thirty thousand groups. Of three thousand rows built, nearly
    /// each a group, both forms alone, the rows are sorted first. Of six
    /// thousand, the grouping a part of eight threads and the sort alone,
    /// the rows are hashed, their groups those of six thousand rows. With
    /// both parts of eight threads, they are sorted first. Of forty thousand
    /// rows, both forms alone, the sort is the cheaper at the groups
    /// estimated and the dearer by more at an eighth of them, so the rows
    /// are hashed. A part whose threads gain nothing costs its work and
    /// its start, and one of one thread runs alone.
    ///
    /// Regression test. The weighing once priced both forms as run on one
    /// thread and took the groups of the logical input's count, and a
    /// grouping a part would have run on eight threads was streamed over
    /// a sort of its rows on one.
    #[test]
    fn a_sort_first_is_weighed_as_each_form_would_run() {
        const VALUES: usize = 40_000;
        const THREADS: usize = 8;
        let db = crate::db::State::with_builtins(Box::new(crate::catalog::MemoryCatalog::default()));
        let planner = PhysicalPlanner::new(&db);
        let input = LogicalPlan::Values {
            rows: vec![vec![Expr::Const(crate::value::Value::Null)]; VALUES],
            types: vec![crate::value::DataType::Boolean],
        };
        let g = Grouping { input: &input, keys: &[0], reads: None, groups: 30_000.0_f64, width: 2, streamable: true };
        let (alone, part) = (Run::ALONE, Run::shared(THREADS, 1.0_f64));
        assert!(planner.sorts_first(g, &built(3_000.0_f64), (alone, alone)));
        assert!(!planner.sorts_first(g, &built(6_000.0_f64), (alone, part)));
        assert!(planner.sorts_first(g, &built(6_000.0_f64), (part, part)));
        assert!(!planner.sorts_first(g, &built(cost_of(VALUES)), (alone, alone)));
        assert!((Run::shared(THREADS, 0.0_f64).cost(100.0_f64) - 100.0_f64 - PART_START).abs() < 1e-9_f64);
        assert_eq!(Run::shared(1, 1.0_f64), Run::ALONE);
    }
}
