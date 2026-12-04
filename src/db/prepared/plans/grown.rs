//! \[DESIGN\] Whether a plan learned still fits the tables it reads
//! (RULES.md D45, D613). A plan learned is learned again once a table it
//! reads gains or loses rows as its statistics would be gathered again
//! for. A plan that reads every table only through index probes is not. A
//! probe finds the rows of its keys, which a table's growth seldom
//! changes, so the plan made by values would be the same. It is learned
//! again only once a probe's estimated rows per probe grows past
//! `OUTGROWN` times its figure as the plan was learned. That figure is its
//! table's rows over the distinct keys of the index columns it fixes.
//! Until then each drift of its tables moves the rows it is measured from.
//! A plan learned before a table it reads had statistics is learned again
//! once they are known, whatever its paths (RULES.md D839). Its estimates
//! were the defaults, which the statistics replace. And a probe's figure
//! taken so is its whole table's rows, not its rows per probe.

use std::sync::Arc;

use crate::catalog::QualifiedName;
use crate::db::State;
use crate::engine::rows::{Refresh, refresh_of};
use crate::index::Probe;
use crate::physical::{JoinProbe, Plan, Preserved, Seen};
use crate::stats::Statistics;
use crate::storage::cost_of;

/// \[DESIGN\] How many times its figure as its plan was learned a probe's
/// estimated rows per probe may grow before the plan is learned again. It
/// is an order of magnitude, past which a probe's rows may well cost more
/// than another path's.
pub(super) const OUTGROWN: f64 = 10.0_f64;

/// What a plan learned is measured from. It holds its tables' rows as it
/// was learned, or last drifted, and whether each had statistics then. Of
/// a plan that reads only through index probes it holds each probe's rows
/// per probe as it was learned.
#[derive(Debug, Clone)]
pub(crate) struct Learnt {
    reads: Arc<[QualifiedName]>,
    rows: Arc<[usize]>,
    known: Arc<[bool]>,
    probes: Option<Arc<[Probed]>>,
}

/// A probe of a plan learned. It holds its table, the columns it fixes,
/// and its estimated rows per probe as the plan was learned (`figure`).
#[derive(Debug, Clone)]
struct Probed {
    table: QualifiedName,
    columns: Vec<usize>,
    figure: f64,
}

/// How a plan learned fits its tables now (`Learnt::now`).
pub(crate) enum Fit {
    /// As it was, because no table drifted.
    Still,
    /// Its tables drifted but its probes did not outgrow it. It is kept,
    /// measured from these rows on.
    Grown(Learnt),
    /// It is to be learned again.
    Moved,
}

impl Learnt {
    /// What `plan`, learned in `st`, reading `reads`, is measured from. It
    /// is its tables as the execution that planned it saw them, `seen`
    /// (RULES.md D1089). So a table whose statistics were gathered after its
    /// planning asked is known by none, and its plan is learned again.
    pub(crate) fn of((st, seen): (&State, &Seen), reads: &Arc<[QualifiedName]>, plan: &Plan) -> Learnt {
        let (mut found, looked) = (Vec::new(), Looked { st, seen: Some(seen) });
        let probe = |(table, columns): (QualifiedName, Vec<usize>)| {
            let figure = figure(looked, &table, &columns);
            Probed { table, columns, figure }
        };
        let probes = probed(plan, st, &mut found).then(|| found.into_iter().map(probe).collect());
        Learnt { reads: Arc::clone(reads), rows: rows_of(looked, reads), known: known_of(looked, reads), probes }
    }

    /// The rows of `reads` in `st`, as the execution saw them, `seen`, of
    /// a query that stopped learning. It learns again once one drifts.
    pub(crate) fn rows((st, seen): (&State, &Seen), reads: &Arc<[QualifiedName]>) -> Learnt {
        let looked = Looked { st, seen: Some(seen) };
        Learnt { reads: Arc::clone(reads), rows: rows_of(looked, reads), known: known_of(looked, reads), probes: None }
    }

    /// How the plan fits its tables in `st` now. It is moved if a table's
    /// statistics became known since it was learned (RULES.md D839). It is
    /// still if no table drifted (`drifted`). It is grown if its probes did
    /// not outgrow it. Else it is moved.
    pub(crate) fn now(&self, st: &State) -> Fit {
        let (reads, looked) = (&self.reads, Looked { st, seen: None });
        if reads.iter().zip(self.known.iter()).any(|(t, &known)| !known && st.statistics_known(t).is_some()) {
            return Fit::Moved;
        }
        if !reads.iter().zip(self.rows.iter()).any(|(t, &was)| drifted(was, looked.rows(t), refresh(st, t))) {
            return Fit::Still;
        }
        let Some(kept) = &self.probes else { return Fit::Moved };
        if kept.iter().any(|p| outgrown(p.figure, figure(looked, &p.table, &p.columns))) {
            return Fit::Moved;
        }
        let known = Arc::clone(&self.known);
        Fit::Grown(Learnt { reads: Arc::clone(reads), rows: rows_of(looked, reads), known, probes: Some(Arc::clone(kept)) })
    }
}

/// Whether a probe of `learned` rows per probe that now has `now` has
/// outgrown its plan, with more than `OUTGROWN` times as many.
fn outgrown(learned: f64, now: f64) -> bool {
    now > learned.max(1.0_f64) * OUTGROWN
}

/// A state's tables as a statement saw them, if `seen` is given, else as
/// they are now.
#[derive(Clone, Copy)]
struct Looked<'a> {
    st: &'a State,
    seen: Option<&'a Seen>,
}

impl Looked<'_> {
    /// `table`'s rows.
    fn rows(self, table: &QualifiedName) -> usize {
        self.seen.map_or_else(|| self.st.row_count(table), |seen| seen.row_count(self.st, table)).unwrap_or(0)
    }

    /// `table`'s statistics, if any.
    fn statistics(self, table: &QualifiedName) -> Option<Arc<dyn Statistics>> {
        self.seen.map_or_else(|| self.st.statistics_known(table), |seen| seen.statistics(self.st, table))
    }
}

/// The rows of each table of `reads`.
fn rows_of(looked: Looked<'_>, reads: &[QualifiedName]) -> Arc<[usize]> {
    reads.iter().map(|t| looked.rows(t)).collect()
}

/// The refresh of `table`'s statistics, as its options set it, else the
/// defaults.
fn refresh(st: &State, table: &QualifiedName) -> Refresh {
    st.catalog.table(table).map_or_else(Refresh::default, |desc| refresh_of(desc, Refresh::default()))
}

/// \[DESIGN\] Whether a table of `was` rows that now has `now` gained or
/// lost more than its statistics are gathered again for by `refresh`
/// (`STATISTICS.REFRESH_FRACTION` of them and `REFRESH_ROWS`), so a plan
/// learned follows what the statistics follow.
fn drifted(was: usize, now: usize, refresh: Refresh) -> bool {
    let least = u32::try_from(refresh.rows).map_or(f64::MAX, f64::from);
    cost_of(now.abs_diff(was)) > cost_of(was) * refresh.fraction + least
}

/// Whether each table of `reads` has statistics.
fn known_of(looked: Looked<'_>, reads: &[QualifiedName]) -> Arc<[bool]> {
    reads.iter().map(|t| looked.statistics(t).is_some()).collect()
}

/// The estimated rows per probe of `table` fixing `columns`. It is its
/// rows over the distinct values its statistics count of them together,
/// or of each apart, multiplied. It is its rows if it fixes none, or if
/// nothing is known.
fn figure(looked: Looked<'_>, table: &QualifiedName, columns: &[usize]) -> f64 {
    let rows = cost_of(looked.rows(table));
    let Some(stats) = looked.statistics(table) else { return rows };
    if columns.is_empty() {
        return rows;
    }
    let apart = || columns.iter().map(|&c| stats.distinct(c)).product::<Option<f64>>();
    let distinct = stats.group_distinct(columns).or_else(apart).unwrap_or(1.0_f64);
    rows / distinct.max(1.0_f64)
}

/// Whether `plan` reads every table through index probes alone, each
/// probe's table and the columns it fixes added to `found`.
fn probed(plan: &Plan, st: &State, found: &mut Vec<(QualifiedName, Vec<usize>)>) -> bool {
    match plan {
        Plan::IndexScan { table, index, probe, .. } => {
            let Some(fixed) = fixed_of(probe) else { return false };
            let Some(ix) = st.catalog.index(index) else { return false };
            found.push((table.clone(), ix.columns.iter().copied().take(fixed).collect()));
            true
        }
        Plan::IndexJoin { outer: Preserved::Inner, spatial: None, left, table, index, probe, .. } => {
            let Some(ix) = st.catalog.index(index) else { return false };
            let Some(fixed) = join_fixed(probe) else { return false };
            found.push((table.clone(), ix.columns.iter().copied().take(fixed).collect()));
            probed(left, st, found)
        }
        Plan::Filter { input, .. }
        | Plan::Project { input, .. }
        | Plan::Aggregate { input, .. }
        | Plan::Distinct { input, .. }
        | Plan::Sort { input, .. }
        | Plan::Limit { input, .. } => probed(input, st, found),
        Plan::Product { left, right, .. } | Plan::HashJoin { left, right, .. } | Plan::Append { left, right, .. } => {
            probed(left, st, found) && probed(right, st, found)
        }
        Plan::Values { .. } => true,
        Plan::SeqScan { .. }
        | Plan::IndexJoin { .. }
        | Plan::Nearest(_)
        | Plan::MergeJoin(_)
        | Plan::SemiJoin(_)
        | Plan::MarkJoin(_)
        | Plan::RangeJoin(_)
        | Plan::OuterJoin { .. }
        | Plan::SetOp { .. }
        | Plan::System { .. }
        | Plan::MergeAppend { .. }
        | Plan::Recursive { .. }
        | Plan::Unnest(..)
        | Plan::Window { .. }
        | Plan::Polymorphic(..)
        | Plan::Recognize { .. }
        | Plan::WorkTable { .. }
        | Plan::Transition { .. }
        | Plan::Shared(_)
        | Plan::Parallel(..)
        | Plan::Transfer(_)
        | Plan::Counted(_) => false,
    }
}

/// How many of an index's first columns an index join's `probe` fixes
/// equal, if it is a probe of a prefix, or of one and bounds (RULES.md
/// D776).
fn join_fixed(probe: &JoinProbe) -> Option<usize> {
    match probe {
        JoinProbe::Prefix(columns) => Some(columns.len()),
        JoinProbe::Range(r) => Some(r.equal.len()),
        JoinProbe::Columns(_) | JoinProbe::Predicate { .. } => None,
    }
}

/// How many of an index's first columns `probe` fixes equal, if it is a
/// probe of keys. Of a comparison it is one if an equality, else none.
fn fixed_of(probe: &Probe) -> Option<usize> {
    match probe {
        Probe::Compare { op, .. } => Some(usize::from(*op == crate::value::CompOp::Eq)),
        Probe::Prefix { equal, .. } | Probe::Range { equal, .. } => Some(equal.len()),
        Probe::Columns(_) | Probe::All | Probe::Predicate { .. } | Probe::Xml(_) => None,
    }
}

// Unit tests of when a table drifts and when a probe outgrows its plan
// (RULES.md R-TEST-1, R-TEST-8).
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D45. A table has drifted from a plan
    /// learned once it gains or loses more than a tenth of its rows and
    /// 50 more, as its statistics are gathered again by default. At the
    /// bound it has not.
    #[test]
    fn a_table_drifts_past_its_statistics_refresh() {
        let by = Refresh::default();
        assert!(!drifted(1000, 1150, by) && drifted(1000, 1151, by));
        assert!(!drifted(1000, 850, by) && drifted(1000, 849, by));
        assert!(!drifted(0, 50, by) && drifted(0, 51, by));
    }

    /// Verifies: [DESIGN] RULES.md D45. A regression test. A table drifts
    /// by its own STATISTICS.REFRESH_FRACTION and REFRESH_ROWS where it
    /// sets them. The defaults were used before.
    #[test]
    fn a_table_drifts_by_its_own_refresh_options() {
        let db = crate::db::Database::new();
        db.schema(
            "CREATE SCHEMA AUTHORIZATION S CREATE TABLE T (K INTEGER) \
             WITH (STATISTICS.REFRESH_FRACTION = 0.5, STATISTICS.REFRESH_ROWS = 0)",
        )
        .unwrap();
        let st = db.snapshot().unwrap();
        let table = QualifiedName { auth: "S".into(), ident: "T".into() };
        let by = refresh(&st, &table);
        assert!(!drifted(1000, 1200, by) && drifted(1000, 1501, by), "a half of its rows, not a tenth and 50");
    }

    /// Verifies: [DESIGN] RULES.md D613. A probe outgrows its plan once its
    /// rows per probe pass ten times its figure as learned, a figure below
    /// one taken as one. At ten times it does not.
    #[test]
    fn a_probe_outgrows_its_plan_past_ten_times_its_rows() {
        assert!(!outgrown(4.0_f64, 40.0_f64) && outgrown(4.0_f64, 40.5_f64));
        assert!(!outgrown(0.25_f64, 10.0_f64) && outgrown(0.25_f64, 10.5_f64), "below one row, as of one");
        assert!(!outgrown(4.0_f64, 1.0_f64), "fewer rows");
    }

    /// Verifies: [DESIGN] RULES.md D1089, D839. A plan learned is measured
    /// from its tables as the execution that planned it saw them. Of one
    /// whose planning asked before a table's statistics were gathered, the
    /// table is known by none, though gathered before the plan is kept. So
    /// the plan is learned again. Of one whose planning asked after, it is
    /// known, and the plan still fits. A query that stopped learning is
    /// measured so too.
    #[test]
    fn a_plan_learned_is_measured_from_what_its_planning_saw() {
        use crate::physical::seen::{named, scanned, ungathered};
        let (db, st) = ungathered(&[("T", 100, 10)]);
        let (seen, reads): (Seen, Arc<[QualifiedName]>) = (Seen::default(), Arc::from(vec![named("T")]));
        assert!(seen.statistics(&st, &named("T")).is_none());
        db.analyze("X.T").unwrap();
        let plan = scanned("T");
        assert!(matches!(Learnt::of((&st, &seen), &reads, &plan).now(&st), Fit::Moved), "gathered since its planning asked");
        assert!(matches!(Learnt::rows((&st, &seen), &reads).now(&st), Fit::Moved), "stopped learning, so too");
        let fresh = Seen::default();
        assert!(matches!(Learnt::of((&st, &fresh), &reads, &plan).now(&st), Fit::Still), "a planning asking afresh");
    }
}
