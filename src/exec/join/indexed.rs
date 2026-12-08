//! The index nested-loop join (`physical/indexed.rs`, RULES.md D35) gives
//! the rows of a product its comparisons keep [X3.135-1986 §5.20 GR2b, §5.21
//! GR2], or of a LEFT outer join [ISO/IEC 9075:1992 §7.5], each row of
//! the left operand joined with the rows an index of the right's table
//! finds for its values, as they are found, those the rest of the
//! condition is true of kept. Of a LEFT join, a left row none is kept of
//! is kept with nulls. The left is read as it is pulled and nothing is
//! held, so its rows' order is the result's, each row's matches in the
//! index's. The
//! statement looks for a cancel before each probe and as each entry is
//! read (RULES.md D44).
//! An unordered spatial join can instead buffer a bounded outer input
//! and scan the table once when estimated cheaper (`indexed/adaptive.rs`).

use std::sync::Arc;

use super::super::entries::{Pruning, Reading, fetch};
use super::super::project::Columns;
use super::super::read::Asked;
use super::super::{Db, RowIter, Runner, Subqueries, broken, eval_cond, execute, failed};
use crate::catalog::{IndexDesc, KeyShape, QualifiedName};
use crate::error::Result;
use crate::functions::ScalarRef;
use crate::index::{Entries, Index, Key, KeyOrder, Using};
use crate::logical::{Cond, Truth};
use crate::memory::MemoryBudget;
use crate::optimizer::prepared;
use crate::physical::{JoinProbe, Plan, Preserved, Spatial, Telling};
use crate::storage::{self, Row, RowId, TableStorage};
use crate::txn::{Stop, TxId};
use crate::value::Value;

mod adaptive;
mod direct;
mod paired;
mod preserved;
mod refined;
mod routed;
mod spanned;

pub(in crate::exec) use direct::{Direct, Given, Pairing};
use preserved::Matched;
use refined::Binding;
use routed::{Opened, Routes};

/// The rows of the index nested-loop join `plan`. Never inlined into
/// `execute`, whose frame every level of a plan adds to the stack (RULES.md
/// R-CF-6).
#[inline(never)]
pub(in crate::exec) fn indexed(plan: Plan, db: &Db, tx: TxId) -> RowIter {
    projected(plan, None, db, tx)
}

/// Fuse a column projection into a join, preserving its full predicate.
#[inline(never)]
pub(in crate::exec) fn projected(mut plan: Plan, output: Option<Columns>, db: &Db, tx: TxId) -> RowIter {
    // Of a left operand of many rows, its probes are made on several
    // threads (RULES.md D1114).
    let degree = super::super::parallel::loop_degree(&mut plan);
    if degree > 1 {
        return super::super::parallel::looped(plan, output, (db, tx), degree);
    }
    let db_for = db.clone();
    projected_over(plan, (output, Box::new(move |left| execute(left, &db_for, tx))), db, tx)
}

/// What gives the rows of a join's operand, of its plan.
pub(in crate::exec) type Reads = Box<dyn FnOnce(Plan) -> RowIter + Send>;

/// \[DESIGN\] (RULES.md D600) The rows of the index join `plan`, its left
/// operand's rows those `read` gives of it, as a stream told a runtime
/// filter gives them.
#[inline(never)]
pub(in crate::exec) fn indexed_over(plan: Plan, read: Reads, db: &Db, tx: TxId) -> RowIter {
    projected_over(plan, (None, read), db, tx)
}

/// `projected`, the rows of its left operand those `read` gives.
pub(in crate::exec) fn projected_over(plan: Plan, (output, read): (Option<Columns>, Reads), db: &Db, tx: TxId) -> RowIter {
    let Plan::IndexJoin { outer, spatial, left, table, index, probe, cond, width, columns: needed, located, watch, .. } = plan else {
        return failed(broken("an index join is not one"));
    };
    let inner = matches!(outer, Preserved::Inner);
    // Of a semi join or an antijoin, the first match decides each left row.
    let first = match outer {
        Preserved::Semi => Some(false),
        Preserved::Anti => Some(true),
        Preserved::Inner | Preserved::Outer | Preserved::Both(_) => None,
    };
    let nulls = (first.is_none() && !inner).then(|| vec![Value::Null; width]);
    let opened = opened(db, &table, &index)
        .and_then(|(storage, found, ix, routes)| Ok((storage, found, ix, routes, Matched::of(outer, &needed, db)?)));
    match opened {
        Ok((storage, found, ix, routes, matched)) => {
            // A routed index's rows are its partitions' (RULES.md D837).
            let pruning = routes.is_none().then(|| Pruning::of(&found, &db.tx));
            let joined = IndexJoin {
                left: Box::new(std::iter::empty()),
                table: Probed {
                    storage,
                    reading: Reading::of(&ix, Some(&needed), found.key_projection()).pruned(pruning),
                    index: found,
                    ix,
                    tx,
                    stop: db.tx.stop_of(tx),
                    located,
                    routes,
                    using: Using::of(db.uses_of(&index)),
                    told: Telling::of(&watch),
                    unlooked: 0,
                },
                budget: prepared::budget(db).filter(|_| matches!(probe, JoinProbe::Predicate { .. })).map(Arc::clone),
                remote: spanned::Remote::of(db, tx, (&table, &probe, located)),
                prepared: None,
                probe,
                cond: cond.map(|c| *c),
                nulls,
                first,
                matched,
                runner: Runner::new(db, tx),
                current: None,
                candidates: 0,
                output,
                refinement: None,
                pending: None,
            };
            driven(joined, (spatial, *left, read), (inner, needed.into_vec()), db)
        }
        Err(e) => failed(e),
    }
}

/// What an index join of `table` by `index` reads, the table's rows, the
/// index, its key's shape, and \[EXTENSION\] of a partitioned table's
/// template, the routes of its probes (`indexed/routed.rs`).
fn opened(db: &Db, table: &QualifiedName, index: &str) -> Result<Opened> {
    if let Some((storage, found, ix, routes)) = routed::opened(db, table, index)? {
        return Ok((storage, found, ix, routes));
    }
    let storage = Arc::clone(db.storage_of(table)?);
    let ix = db.catalog.index(index).map(IndexDesc::key_shape).ok_or_else(|| broken(&format!("no index {index}")))?;
    Ok((storage, Arc::clone(db.index_of(index)?), ix, None))
}

/// `joined` driven by the rows of `left`, as `read` gives them, or, of a
/// spatial join, perhaps by a scan of its table (`indexed/adaptive.rs`) or
/// a traversal of both tables' trees (`indexed/paired.rs`).
fn driven(
    mut joined: IndexJoin,
    (spatial, left, read): (Option<Box<Spatial>>, Plan, Reads),
    (inner, needed): (bool, Vec<usize>),
    db: &Db,
) -> RowIter {
    match spatial.map(|spatial| *spatial) {
        Some(Spatial::Paired(paired)) => paired::start(joined, (*paired, left), db),
        Some(Spatial::Adaptive) => {
            joined.left = read(left);
            if inner { adaptive::start(joined, needed, db) } else { Box::new(joined) }
        }
        None => {
            joined.left = read(left);
            Box::new(joined)
        }
    }
}

/// The table an index join probes, its storage, the index, its columns,
/// what every fetch of its rows shares, read as `tx` sees them, the
/// statement's stop looked at, and whether each row is followed by its id
/// (`LogicalPlan::Scan`).
struct Probed {
    storage: Arc<dyn TableStorage>,
    index: Arc<dyn Index>,
    ix: KeyShape,
    /// The columns the query uses, chosen once, and the leaf last read, so
    /// rows side by side are fetched from it (`exec/entries.rs`).
    reading: Reading,
    tx: TxId,
    stop: Option<Arc<Stop>>,
    located: bool,
    /// \[EXTENSION\] Of a partitioned table's template, each partition's
    /// index, a probe routed to those its values may be in.
    routes: Option<Routes>,
    /// Its probes and the entries they gave, counted as the index's
    /// (RULES.md D522).
    using: Using,
    /// \[EXTENSION\] The entries its probes gave, told its node's count
    /// by batch (RULES.md D2642).
    told: Telling,
    /// \[DESIGN\] The entries read since the stop was last looked at
    /// (`LOOK_EVERY`, RULES.md D3963).
    unlooked: usize,
}

/// \[DESIGN\] The most entries a probe's join reads between two looks at
/// its statement's stop, a batch's rows (RULES.md D3963). A stream read by
/// batch looks once a batch (D44), so a cancel waits no longer here than
/// it does there. Each probe looks as it begins too.
const LOOK_EVERY: usize = storage::BATCH_ROWS;

impl Probed {
    /// Binds the outer row and records the comparison read, or for a
    /// spatial predicate the region the index reads, or else the whole
    /// table (`exec/read.rs`). A NULL operand selects no entries.
    fn entries(&mut self, binding: &JoinProbe, row: &Row) -> Result<Entries> {
        self.look()?;
        let Some(probe) = binding.bind(row, self.ix.columns.len())? else {
            return Ok(Box::new(std::iter::empty()));
        };
        Asked::of(&*self.index, &self.ix, &probe).record(&*self.storage, self.tx)?;
        self.reading.next_probe();
        self.using.searched();
        let entries = match &self.routes {
            Some(routes) => routes.search(&probe),
            None => Arc::clone(&self.index).search(&probe, KeyOrder::Ascending),
        };
        Ok(entries)
    }

    /// Looks at the statement's stop, and counts the entries read anew.
    fn look(&mut self) -> Result<()> {
        self.unlooked = 0;
        self.stop.as_deref().map_or(Ok(()), Stop::check)
    }

    /// The row of the entry `(key, id)`, if the version `tx` sees has it,
    /// followed by its id if located.
    fn row(&mut self, entry: Result<(Key, RowId)>) -> Result<Option<Row>> {
        let (key, id) = entry?;
        self.unlooked = self.unlooked.saturating_add(1);
        if self.unlooked >= LOOK_EVERY {
            self.look()?;
        }
        self.using.gave(1);
        self.told.add(1);
        let found = fetch(&*self.storage, &self.ix, &mut self.reading, (self.tx, id), &key)?;
        Ok(found.map(|(_, mut row)| {
            if self.located {
                row.push(storage::located(id));
            }
            row
        }))
    }
}

/// [X3.135-1986 §5.20 GR2b, §5.21 GR2; ISO/IEC 9075:1992 §7.5] each left
/// row with the rows of the table its keys find that `cond` is true of,
/// or, if `nulls` (a LEFT join), with them if there are none.
struct IndexJoin {
    left: RowIter,
    table: Probed,
    /// The outer columns and comparisons bound for each search.
    probe: JoinProbe,
    cond: Option<Cond>,
    /// Optional scalar implementations prepared for the current outer row,
    /// under the same optimizer switch and memory budget as constant calls.
    budget: Option<Arc<MemoryBudget>>,
    prepared: Option<Cond>,
    /// Of a LEFT or FULL join, the nulls of a table row.
    nulls: Option<Vec<Value>>,
    /// \[DESIGN\] Of a semi join, false, of an antijoin, true. Each left
    /// row is given alone, at its first match or of none (RULES.md D540).
    first: Option<bool>,
    /// Of a FULL join, the table rows paired, and then those that were not.
    matched: Option<Matched>,
    runner: Runner,
    /// The left row being joined, the entries found for it, being read,
    /// and whether one was kept.
    current: Option<(Row, Entries, bool)>,
    /// Candidate fetches of the current or just-completed probe. An
    /// adaptive join observes this work before requesting extra estimates.
    candidates: usize,
    output: Option<Columns>,
    /// A single spatial conjunct can refine borrowed rows before their
    /// selected output is built. Residuals retain the full row evaluator.
    refinement: Option<(Binding, ScalarRef)>,
    /// \[EXTENSION\] Of a table whose rows lie on other ranges too, the
    /// outer rows read ahead and the rows their keys found there
    /// (`indexed/spanned.rs`).
    remote: Option<spanned::Remote>,
    /// The row of another range the current outer row's key found, not yet
    /// paired with it.
    pending: Option<Row>,
}

enum Step {
    Row(Row),
    ProbeEnd,
    End,
}

impl IndexJoin {
    /// The next outer row and its index's entries here, none past the
    /// last. \[EXTENSION\] Of a table whose rows lie on other ranges too,
    /// an outer row whose key another range holds has none here, and the
    /// row found there waits in `pending` (RULES.md D3774).
    fn next_outer(&mut self) -> Result<Option<(Row, Entries)>> {
        let next = match &mut self.remote {
            Some(remote) => remote.next(&mut self.left, &self.probe)?,
            None => self.left.next().transpose()?.map(|l| (l, None)),
        };
        let Some((l, there)) = next else { return Ok(None) };
        let entries: Entries = match there {
            Some(row) => {
                self.pending = row;
                Box::new(std::iter::empty())
            }
            None => self.table.entries(&self.probe, &l)?,
        };
        Ok(Some((l, entries)))
    }

    /// Probe boundaries let adaptive execution change the remaining work
    /// without repeating any outer row whose results have been emitted.
    fn advance(&mut self) -> Result<Step> {
        loop {
            if self.matched.as_ref().is_some_and(Matched::started) {
                return self.unmatched();
            }
            let Some((l, mut entries, found)) = self.current.take() else {
                let Some((l, entries)) = self.next_outer()? else { return self.unmatched() };
                self.prepare(&l)?;
                self.current = Some((l, entries, false));
                self.candidates = 0;
                continue;
            };
            // [EXTENSION] The row another range found for it, first.
            if let Some(r) = self.pending.take() {
                self.candidates = self.candidates.saturating_add(1);
                let kept = self.paired_row(&l, r);
                self.current = Some((l, entries, found || matches!(kept, Ok(Some(_)))));
                if let Some(joined) = kept? {
                    return self.decided(joined);
                }
                continue;
            }
            let Some(entry) = entries.next() else {
                self.prepared = None;
                self.refinement = None;
                // Once its entries are read, a left row of an antijoin is kept alone if none was.
                if let (Some(true), false) = (self.first, found) {
                    return self.project(l).map(Step::Row);
                }
                // Of a LEFT join, kept with nulls if none was.
                if let (Some(nulls), false) = (&self.nulls, found) {
                    let row = l.into_iter().chain(nulls.iter().cloned()).collect();
                    return self.project(row).map(Step::Row);
                }
                return Ok(Step::ProbeEnd);
            };
            self.candidates = self.candidates.saturating_add(1);
            let id = entry.as_ref().ok().map(|(_, id)| *id);
            let kept = self.paired(&l, entry);
            let paired = matches!(kept, Ok(Some(_)));
            self.current = Some((l, entries, found || paired));
            if let (true, Some(matched), Some(id)) = (paired, self.matched.as_mut(), id) {
                matched.add(id)?;
            }
            if let Some(joined) = kept? {
                return self.decided(joined);
            }
        }
    }

    /// The step of a pair the condition kept, `joined`. It is the pair, or
    /// of a semi join its left row, or of an antijoin none, its other
    /// entries left unread.
    fn decided(&mut self, joined: Row) -> Result<Step> {
        let Some(anti) = self.first else { return Ok(Step::Row(joined)) };
        let Some((l, _, _)) = self.current.take() else { return Err(broken("an index semi join lost its left row")) };
        self.prepared = None;
        self.refinement = None;
        if anti { Ok(Step::ProbeEnd) } else { self.project(l).map(Step::Row) }
    }

    /// `l` joined with the row of `entry`, if the version read has it and
    /// the condition is true of the pair.
    fn paired(&mut self, l: &Row, entry: Result<(Key, RowId)>) -> Result<Option<Row>> {
        let Some(r) = self.table.row(entry)? else { return Ok(None) };
        self.paired_row(l, r)
    }

    /// `l` joined with `r`, a row of the table, if the condition is true of
    /// the pair.
    fn paired_row(&mut self, l: &Row, r: Row) -> Result<Option<Row>> {
        if let (Some(output), Some((binding, function))) = (&self.output, &self.refinement) {
            let kept = binding.intersects(l, &r, function, self.runner.temp_lobs())?;
            return kept.then(|| output.pair(l, &r)).transpose();
        }
        let joined: Row = l.iter().cloned().chain(r).collect();
        let kept = match self.prepared.as_ref().or(self.cond.as_ref()) {
            Some(c) => eval_cond(c, &joined, &self.runner)? == Truth::True,
            None => true,
        };
        kept.then(|| self.project(joined)).transpose()
    }

    /// Of a FULL join whose outer rows are all probed, the next table row
    /// no probe paired, or else the end.
    fn unmatched(&mut self) -> Result<Step> {
        let Some(matched) = self.matched.as_mut() else { return Ok(Step::End) };
        match matched.next(&self.table, &self.runner)? {
            Some(row) => self.project(row).map(Step::Row),
            None => Ok(Step::End),
        }
    }

    fn project(&self, row: Row) -> Result<Row> {
        match &self.output {
            Some(output) => output.take(row),
            None => Ok(row),
        }
    }

    fn prepare(&mut self, row: &Row) -> Result<()> {
        self.refinement = None;
        self.prepared = None;
        if self.output.is_some()
            && self.nulls.is_none()
            && self.first.is_none()
            && let Some(binding) = Binding::of(self, row.len()).filter(|binding| binding.rest.is_none())
        {
            let function = binding.prepared(row, self.budget.as_ref())?;
            self.refinement = Some((binding, function));
            return Ok(());
        }
        self.prepared = self.cond.as_ref().zip(self.budget.as_ref()).map(|(cond, budget)| prepared::joining(cond, row, budget));
        Ok(())
    }
}

impl Iterator for IndexJoin {
    type Item = Result<Row>;

    fn next(&mut self) -> Option<Result<Row>> {
        loop {
            match self.advance() {
                Ok(Step::Row(row)) => return Some(Ok(row)),
                Ok(Step::End) => return None,
                Ok(Step::ProbeEnd) => {}
                Err(error) => return Some(Err(error)),
            }
        }
    }
}

// Unit tests of plans the executor cannot run (RULES.md R-TEST-1, R-ERR-1).
#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{MemoryCatalog, QualifiedName, TableDesc};
    use crate::db::State;
    use crate::engine::rows::{ROW_STORE, RowStore, TableOptions};
    use crate::error::Code;
    use crate::storage::StorageEngine;
    use crate::txn::NO_TRANSACTION;

    /// An index join of no left rows, of the table `A.E` by the index `I`.
    fn join_of_e() -> Plan {
        let name = QualifiedName { auth: "A".into(), ident: "E".into() };
        Plan::IndexJoin {
            watch: crate::physical::Watch::default(),
            outer: Preserved::Inner,
            spatial: None,
            left: Box::new(Plan::Values { rows: Vec::new(), detail: String::new() }),
            table: name,
            index: "I".into(),
            method: "".into(),
            probe: JoinProbe::Prefix(Box::new([])),
            cond: None,
            width: 0,
            columns: Box::new([]),
            detail: "".into(),
            est: 0.0_f64,
            cost: 0.0_f64,
            located: false,
        }
    }

    /// Verifies: [DESIGN] an index join given a plan of another kind, of a
    /// table the state lacks, or of an index it lacks, yields SQLCODE -910
    /// rather than panicking (RULES.md R-ERR-1).
    #[test]
    fn a_join_of_what_is_not_there_is_reported() {
        let code =
            |st: &Arc<State>, plan: Plan| indexed(plan, &Db::of(st), NO_TRANSACTION).collect::<Result<Vec<Row>>>().err().map(|e| e.code);
        let mut st = State::with_builtins(Box::new(MemoryCatalog::default()));
        let empty = Arc::new(State::with_builtins(Box::new(MemoryCatalog::default())));
        assert_eq!(code(&empty, Plan::Values { rows: Vec::new(), detail: String::new() }), Some(Code::Api));
        assert_eq!(code(&empty, join_of_e()), Some(Code::Api), "no table");
        let desc = TableDesc {
            periods: Vec::new(),
            typed: None,
            name: QualifiedName { auth: "A".into(), ident: "E".into() },
            columns: vec![],
            constraints: vec![],
            engine: ROW_STORE.into(),
            options: Vec::new(),
            generation: 0,
            temporary: None,
            span: 0,
        };
        st.storage
            .insert(Arc::new(desc.name.clone()), Arc::from(RowStore::in_memory(TableOptions::default()).create_table(&desc).unwrap()));
        assert_eq!(code(&Arc::new(st), join_of_e()), Some(Code::Api), "no index");
    }
}
