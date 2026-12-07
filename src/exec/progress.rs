//! \[EXTENSION\] A running statement's progress (RULES.md D2641 to D2645).
//! As a statement is about to run its plan, each scan, index scan, index
//! join and sort of the plan is given a count of its rows done
//! (`physical/watch.rs`), and the statement keeps the list of them, each
//! with its node's number and the rows the planner estimated it does.
//! The session lists the statement's progress while the statement holds
//! it (`txn/stop/activity.rs`), so a statement ended, or a cursor closed,
//! leaves no row behind. The statement's hold (`Held`) ends the listing
//! as it is let go, whoever still holds the counts, as a spread part's
//! feeders may for a moment past the statement (RULES.md D4215). A server shows it beside CONNECTIONS, in
//! INFORMATION_SCHEMA.STATEMENT_PROGRESS.
//!
//! A node's number is its place in the plan's nodes taken in preorder,
//! inputs in the order EXPLAIN shows them, as the plan's identifier walks
//! them (`physical/fingerprint.rs`, RULES.md D2545). So the identifier
//! and the number together name one step of one plan, on every run of it.
//!
//! A node read in parallel counts on as many stripes as the part runs
//! threads, each thread on its own (`sync::Summed`). An index's build and
//! a load are a node alone, of no plan (`single`).

mod spread;

// Unit tests of what a statement's progress shows (RULES.md R-TEST-1,
// R-TEST-8).
#[cfg(test)]
mod tests;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::physical::{Count, Form, Plan, Telling, Watch, Watching, parallel_rows, pushed};

pub use spread::{Members, Told};

/// \[EXTENSION\] The kind of a node that counts no plan's rows, of an index
/// built (RULES.md D2643).
pub const INDEX_BUILD: &str = "CREATE INDEX";
/// \[EXTENSION\] The kind of a node that counts no plan's rows, of a load's
/// rows written (RULES.md D2644).
pub const LOAD: &str = "LOAD";

/// \[EXTENSION\] What runs at the end of each batch a node counts, for
/// every statement of the database, under the feature `test-hooks` alone.
/// Without it, it holds nothing.
#[derive(Default)]
pub struct Paced(#[cfg(feature = "test-hooks")] std::sync::Mutex<Option<crate::physical::Pace>>);

impl std::fmt::Debug for Paced {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Paced")
    }
}

#[cfg(feature = "test-hooks")]
impl crate::db::Database {
    /// \[EXTENSION\] Runs `pace` at the end of each batch each node of its
    /// statements counts from now, or nothing, so a test holds a scan
    /// between two batches while it reads the scan's progress (RULES.md
    /// D2642).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn pace_progress(&self, pace: Option<crate::physical::Pace>) -> crate::error::Result<()> {
        self.snapshot()?.ran.pace.set(pace);
        Ok(())
    }
}

#[cfg(feature = "test-hooks")]
impl Paced {
    /// Runs `pace` at the end of each batch counted from now, or nothing.
    pub fn set(&self, pace: Option<crate::physical::Pace>) {
        *crate::sync::lock_builtin(&self.0) = pace;
    }

    /// What runs now.
    fn get(&self) -> Option<crate::physical::Pace> {
        crate::sync::lock_builtin(&self.0).clone()
    }
}

/// \[EXTENSION\] One node's progress, as a reader sees it at one moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progress {
    /// The identifier of the plan the node is of, none for an index's
    /// build or a load.
    pub plan: Option<u64>,
    /// When its statement began, as a timestamp's instant.
    pub began: i64,
    /// Its number in the plan, as the module says.
    pub node: u32,
    /// Its kind, the operator's name as the plan's identifier names it.
    pub kind: &'static str,
    /// The member of a replica group whose part counted these rows, none
    /// for this node's own.
    pub member: Option<u64>,
    /// The rows done so far, none for a member's that told no count, as
    /// one of an older build does not.
    pub rows: Option<u64>,
    /// \[EXTENSION\] Of a member's row, the microseconds from its feed's
    /// start to the last message it sent, and the bytes its messages held,
    /// none for the node's own row and before any message (RULES.md D3575).
    pub moved: Option<(u64, u64)>,
    /// The rows the planner estimated it does, none if it made no
    /// estimate.
    pub estimated: Option<u64>,
}

/// One node a statement counts.
struct Node {
    /// Its number.
    id: u32,
    /// Its kind.
    kind: &'static str,
    /// Its estimate.
    estimated: Option<u64>,
    /// Its rows done, held here so that its count is no allocation of its
    /// own.
    rows: Watching,
}

/// \[EXTENSION\] What a statement counts of its progress.
pub struct Watched {
    /// Its plan's identifier, if it runs a plan.
    plan: Option<u64>,
    /// When it began.
    began: i64,
    /// Its nodes that count, in order of number.
    nodes: Vec<Node>,
    /// Set as its statement lets it go, after which it is never listed
    /// (RULES.md D4215).
    ended: AtomicBool,
}

impl std::fmt::Debug for Watched {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Watched").field("plan", &self.plan).field("began", &self.began).finish_non_exhaustive()
    }
}

impl Watched {
    /// Each node's progress now, the rows each member told of it after its
    /// own.
    pub fn progress(&self) -> Vec<Progress> {
        let mut shown = Vec::with_capacity(self.nodes.len());
        for node in &self.nodes {
            let row = |member: Option<u64>, rows: Option<u64>, moved: Option<(u64, u64)>| Progress {
                plan: self.plan,
                began: self.began,
                node: node.id,
                kind: node.kind,
                member,
                rows,
                moved,
                estimated: node.estimated,
            };
            shown.push(row(None, Some(node.rows.rows()), None));
            shown.extend(node.rows.told().into_iter().map(|t| row(Some(t.member), t.rows, t.moved)));
        }
        shown
    }
}

/// The kind of `node`, its estimate of rows done and its watch, if it
/// counts them. A sort's estimate is its input's rows, which it takes all
/// of before it gives one.
fn counts(node: &Plan) -> Option<(&'static str, Option<f64>, &Watch)> {
    match node {
        Plan::SeqScan { watch, .. } => Some(("SeqScan", node.est(), watch)),
        Plan::IndexScan { covering, watch, .. } => Some((if *covering { "IndexOnlyScan" } else { "IndexScan" }, node.est(), watch)),
        Plan::IndexJoin { watch, .. } => Some(("IndexJoin", node.est(), watch)),
        Plan::Sort { input, watch, .. } => Some(("Sort", input.est(), watch)),
        Plan::Nearest(_)
        | Plan::Filter { .. }
        | Plan::Product { .. }
        | Plan::HashJoin { .. }
        | Plan::OuterJoin { .. }
        | Plan::MergeJoin(_)
        | Plan::RangeJoin(_)
        | Plan::SemiJoin(_)
        | Plan::MarkJoin(_)
        | Plan::Aggregate { .. }
        | Plan::Project { .. }
        | Plan::Distinct { .. }
        | Plan::SetOp { .. }
        | Plan::Values { .. }
        | Plan::Append { .. }
        | Plan::MergeAppend { .. }
        | Plan::System { .. }
        | Plan::Limit { .. }
        | Plan::Recursive { .. }
        | Plan::WorkTable { .. }
        | Plan::Transition { .. }
        | Plan::Unnest(_)
        | Plan::Window { .. }
        | Plan::Recognize { .. }
        | Plan::Polymorphic(_)
        | Plan::Parallel(_)
        | Plan::Counted(_)
        | Plan::Transfer(_)
        | Plan::Shared(_) => None,
    }
}

/// \[EXTENSION\] A statement's hold on its progress, which lists it while
/// held (RULES.md D4215). The nodes' counts are held too by what runs the
/// plan, by a member's feeder of a spread part among them, which may end
/// a moment after the statement. So the hold marks the progress ended as
/// it is let go, before the statement's end is answered, and a reader
/// never sees the progress of a statement that ended, whatever its
/// transaction did after.
#[derive(Debug)]
pub struct Held(Arc<Watched>);

impl Held {
    /// The hold on `watched`, listed until it is let go.
    pub(crate) fn new(watched: Arc<Watched>) -> Held {
        Held(watched)
    }

    /// The count of its first node, an index's build's or a load's.
    pub(crate) fn first(&self) -> Option<Count> {
        (!self.0.nodes.is_empty()).then(|| Count::new(Arc::clone(&self.0), 0))
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        self.0.ended.store(true, Ordering::Release);
    }
}

/// The estimate `est` as rows, none if there is none.
fn estimated(est: Option<f64>) -> Option<u64> {
    est.filter(|e| e.is_finite()).map(|e| u64::try_from(parallel_rows(e.max(0.0_f64))).unwrap_or(u64::MAX))
}

/// What a statement about to run `plan`, of identifier `id`, begun when
/// `began` says, counts, each node that counts given its count. An `id` of 0,
/// none noted, is made in the same walk, which numbers the nodes in the
/// order the identifier takes them (`physical/fingerprint.rs`). None if no
/// node counts, and then `began` is not asked. The nodes' counts are held
/// in the one list, and given to their nodes once it is made, so the nodes
/// allocate none of their own.
pub(crate) fn watched(plan: &Plan, id: u64, began: impl FnOnce() -> i64, pace: Option<&Paced>) -> Option<Arc<Watched>> {
    let mut form = (id == 0).then(Form::new);
    let mut nodes = Vec::new();
    // The watches to give, in the order of `nodes`, the first apart as most
    // plans count one node alone.
    let (mut first, mut rest): (Option<&Watch>, Vec<&Watch>) = (None, Vec::new());
    let mut number = 0_u32;
    let mut stack = vec![(plan, 1_usize)];
    while let Some((node, threads)) = stack.pop() {
        if let Some((kind, est, watch)) = counts(node) {
            nodes.push(Node { id: number, kind, estimated: estimated(est), rows: made(threads, pace) });
            if first.is_none() { first = Some(watch) } else { rest.push(watch) }
        }
        number = number.saturating_add(1);
        let threads = if let Plan::Parallel(p) = node { p.degree.max(threads) } else { threads };
        let inputs = pushed(node, &mut stack, threads);
        if let Some(form) = form.as_mut() {
            form.node(node, inputs);
        }
    }
    let first = first?;
    let named = form.map_or(id, |f| f.digest());
    let watched = Arc::new(Watched { plan: Some(named), began: began(), nodes, ended: AtomicBool::new(false) });
    for (at, watch) in std::iter::once(first).chain(rest).enumerate() {
        watch.give(Count::new(Arc::clone(&watched), at));
    }
    Some(watched)
}

/// What an index's build or a load, `kind`, begun at `began`, counts, its
/// rows estimated at `estimated`, added to by up to `threads` threads at
/// once, and its count.
pub(crate) fn single(kind: &'static str, (estimated, began): (Option<u64>, i64), threads: usize, pace: Option<&Paced>) -> Arc<Watched> {
    let nodes = vec![Node { id: 0, kind, estimated, rows: made(threads, pace) }];
    Arc::new(Watched { plan: None, began, nodes, ended: AtomicBool::new(false) })
}

impl Watched {
    /// Whether its statement has let it go (RULES.md D4215).
    pub(crate) fn ended(&self) -> bool {
        self.ended.load(Ordering::Acquire)
    }

    /// The counts of one node of no statement, that `stripes` threads may
    /// add to at once, never listed.
    pub(crate) fn alone(stripes: usize) -> Watched {
        let nodes = vec![Node { id: 0, kind: "", estimated: None, rows: Watching::new(stripes) }];
        Watched { plan: None, began: 0, nodes, ended: AtomicBool::new(false) }
    }

    /// The count of its node at place `at`.
    pub(crate) fn watching(&self, at: usize) -> Option<&Watching> {
        self.nodes.get(at).map(|n| &n.rows)
    }
}

/// A count of `threads` stripes, paced as `pace` asks under `test-hooks`.
#[cfg_attr(not(feature = "test-hooks"), expect(unused_variables, reason = "the pace is a test's alone (R-DEV-1)"))]
fn made(threads: usize, pace: Option<&Paced>) -> Watching {
    let watching = Watching::new(threads);
    #[cfg(feature = "test-hooks")]
    let watching = watching.paced(pace.and_then(Paced::get));
    watching
}

/// \[EXTENSION\] `rows`, each counted as done of the node `watch` counts,
/// if it counts (RULES.md D2642), as a sort takes its input's rows.
pub(crate) fn told_rows(rows: super::RowIter, watch: &Watch) -> super::RowIter {
    if watch.counted().is_none() {
        return rows;
    }
    let mut telling = Telling::of(watch);
    Box::new(rows.inspect(move |row| {
        if row.is_ok() {
            telling.add(1);
        }
    }))
}

/// \[EXTENSION\] `batches`, the rows each keeps counted as done of the node
/// `watching` counts, if one (RULES.md D2642), as a sort takes its input's
/// rows or a morsel of a parallel scan reads its table's.
pub(crate) fn told_batches(batches: super::batch::Batches, watching: Option<&Count>) -> super::batch::Batches {
    if watching.is_none() {
        return batches;
    }
    let mut telling = Telling::to(watching.cloned());
    Box::new(batches.inspect(move |kept| {
        if let Ok((batch, sel)) = kept {
            let rows = sel.as_ref().map_or(batch.rows, crate::storage::Sel::len);
            telling.batch(u64::try_from(rows).unwrap_or(u64::MAX));
        }
    }))
}

/// \[EXTENSION\] `rows`, a morsel of a parallel scan read row by row, each
/// counted as read of the scan `watching` counts, if one (RULES.md D2642).
pub(crate) fn told_read(rows: crate::storage::Rows, watching: Option<&Count>) -> crate::storage::Rows {
    if watching.is_none() {
        return rows;
    }
    let mut telling = Telling::to(watching.cloned());
    Box::new(rows.inspect(move |row| {
        if row.is_ok() {
            telling.add(1);
        }
    }))
}
