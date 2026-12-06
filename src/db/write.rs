//! The rows a data-changing statement works on. These are the candidate rows
//! of INSERT, from a query expression [X3.135-1986 §8.7; ISO/IEC 9075:1992
//! §13.8], and the object rows of searched UPDATE and DELETE [X3.135-1986
//! §8.5, §8.12].

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::Arc;

use super::assignment::{candidate, check_option};
use super::defaults::default_row;
use super::generated::{Generating, Inserted};
use super::integrity::Effects;
use super::prepared::{Keeping, KeptPlan};
use super::routines::Hosted;
use super::{Session, State, StatementContext, plan_written, rule, set_columns};
use crate::ast::{InsertSource, InsertStatement, QueryExpression, SelectList, SelectSublist};
use crate::binder::{self, BoundWrite, INSERT_RULE, ObjectColumn, ViewCheck};
use crate::catalog::{ColumnDesc, Horizon, Principal, QualifiedName, TableDesc};
use crate::error::{At, Result};
use crate::exec::{Db, HeldRows, Runner, Slots, Subqueries, eval_cond, row_entries};
use crate::index::Probe;
use crate::logical::{Expr, LogicalPlan, Truth, filled};
use crate::params::{Load, Params};
use crate::physical::{Described, Kept as KeptPhysical, Plan};
use crate::storage::{Row, RowId};
use crate::txn::{Again, Txn};
use crate::value::datetime::Now;
use crate::value::{Value, assign};

mod bulk;
mod degree;
mod deleted;
mod direct;
mod given;
mod inserted;
mod into;
mod lanes;
mod pointed;
mod portion;
pub(crate) mod system_time;
mod targets;

use degree::degree_at;
pub(super) use deleted::{delete_rows, delete_searched};
pub(super) use direct::{Pointed, point_change};
pub(super) use given::not_given;
pub(super) use into::{INSERT_RULES, InsertInto, InsertRules, object_columns};
pub(super) use targets::{Targets, insert_target_in};

/// The table an INSERT puts rows in, and its object columns [X3.135-1986
/// §8.7 SR3, SR4].
#[derive(Debug, Clone)]
pub(super) struct Target {
    /// The base table. It is the table named, or an updatable view's
    /// [X3.135-1986 §6.5 GR2].
    name: QualifiedName,
    /// The base table's descriptor.
    desc: Arc<TableDesc>,
    /// The object columns, as columns of the base table.
    object: Vec<usize>,
    /// [X3.135-1986 §8.7 GR2; ISO/IEC 9075:1992 §11.19 GR11] The views
    /// WITH CHECK OPTION the INSERT spans.
    checks: Vec<ViewCheck>,
    /// [ISO/IEC 9075:1992 §13.8 GR4b i] The default of each column of the
    /// base table.
    defaults: Row,
    /// [ISO/IEC 9075-2:2023 §15.11 GR3a, GR6a] What each row is given of
    /// the identity column, if no value is, and of each generated column.
    generating: Generating,
}

impl Target {
    /// The object columns, in order.
    fn columns(&self) -> impl Iterator<Item = &ColumnDesc> {
        self.object.iter().filter_map(|&c| self.desc.columns.get(c))
    }

    /// The base table.
    pub(super) fn name(&self) -> &QualifiedName {
        &self.name
    }

    /// The object columns, as columns of the base table, in order.
    pub(super) fn object(&self) -> &[usize] {
        &self.object
    }

    /// The views WITH CHECK OPTION the insert spans.
    pub(super) fn checks(&self) -> &[ViewCheck] {
        &self.checks
    }

    /// The object columns as a binder takes them. Each is its column, its
    /// default, and, for an identity column whose values the insert gives,
    /// the generator DEFAULT draws from.
    pub(super) fn objects(&self) -> Vec<ObjectColumn> {
        self.columns()
            .zip(&self.object)
            .map(|(col, &c)| ObjectColumn {
                desc: col.clone(),
                default: self.defaults.get(c).cloned().unwrap_or(Value::Null),
                draws: col.identity().filter(|_| !self.generating.draws()).map(|i| Arc::new(i.sequence.clone())),
            })
            .collect()
    }

    /// It, with the defaults of a statement of `user` at `now`. A prepared
    /// statement's kept plan takes it again so (RULES.md D45).
    ///
    /// # Errors
    ///
    /// As `default_row` fails.
    pub(super) fn refreshed(self, user: Principal<'_>, now: Now) -> Result<Target> {
        Ok(Target { defaults: default_row(&self.desc, user, now)?, ..self })
    }

    /// [X3.135-1986 §8.7 GR1a, b, GR5, GR7] The candidate row for the
    /// insert values `values`. Each column holds its default [ISO/IEC
    /// 9075:1992 §13.8 GR4b i], or null if it has none. Each object column
    /// is set to its value instead [GR4b ii]. Then its identity column takes
    /// its next value, if it takes one, and each generated column its value
    /// [ISO/IEC 9075-2:2023 §15.11 GR3a, GR6a]. These are found by `st`,
    /// with warnings to `subqueries`.
    pub(super) fn candidate(&self, st: &State, values: Row, subqueries: &dyn Subqueries) -> Result<Row> {
        let mut row = self.defaults.clone();
        for (v, &c) in values.into_iter().zip(&self.object) {
            // The object columns are columns of T [X3.135-1986 §8.7 SR3], so both lookups succeed.
            let (Some(col), Some(slot)) = (self.desc.columns.get(c), row.get_mut(c)) else {
                return Err(rule(format!("[X3.135-1986 §8.7 SR3] {} has no column {c}", self.name)));
            };
            *slot = assign(v, &col.data_type, "ISO/IEC 9075:1992 §13.8 GR4b iii")?;
        }
        self.generating.give(st, &mut row, subqueries)?;
        Ok(row)
    }
}

/// An UPDATE or DELETE as one execution runs it. It is the statement as
/// bound, shared with the plan a prepared statement keeps (RULES.md D45).
/// For a kept plan it also has the execution's values. Its SET values, its
/// search condition and its object rows' kept plan read them where they
/// are, as slots (RULES.md D610).
pub(super) struct Written {
    /// As bound. For a kept plan, its slots are unfilled.
    pub(super) bound: Arc<BoundWrite>,
    /// The plan of its object rows.
    rows: ObjectRows,
    /// The values of its slots, for a kept plan.
    slots: Option<Slots>,
}

/// The plan of an UPDATE's or DELETE's object rows.
enum ObjectRows {
    /// As bound, planned as the statement runs.
    Bound,
    /// A kept plan's, filled, planned as the statement runs.
    Filled(LogicalPlan),
    /// Its kept plan, as this execution runs it (`physical::Kept`), or one
    /// planned for it as a plan is learned, the tables it reads, and how
    /// the plan is planned again to be listed with STATEMENT_PLANS, if it
    /// is (RULES.md D3578). The plan is boxed, as its nodes' progress
    /// counts make it the largest.
    Kept(Box<Plan>, Arc<[QualifiedName]>, Option<Described>),
    /// Its kept plan, a point read, whose row is read without the
    /// executor's operators (RULES.md D752), and the tables it reads. The
    /// last is its probe, placed with this execution's values, if it was
    /// placed already (RULES.md D911).
    Point(Arc<KeptPhysical>, Arc<[QualifiedName]>, Option<Probe>),
}

impl Written {
    /// `bound`, as a statement not prepared runs it.
    pub(super) fn of(bound: BoundWrite) -> Written {
        Written { bound: Arc::new(bound), rows: ObjectRows::Bound, slots: None }
    }

    /// `bound`, a kept plan, run with the values `slots`. Its object rows
    /// are found by `kept`, its plan and the tables it reads, if given.
    /// Else they are found by its logical plan, filled to be planned with
    /// its values.
    ///
    /// # Errors
    ///
    /// As `logical::filled` fails.
    pub(super) fn slotted(
        bound: Arc<BoundWrite>,
        kept: Option<(Plan, Arc<[QualifiedName]>, Option<Described>)>,
        slots: Slots,
    ) -> Result<Written> {
        let rows = match kept {
            Some((plan, reads, described)) => ObjectRows::Kept(Box::new(plan), reads, described),
            None => ObjectRows::Filled(filled(bound.rows.clone(), &slots)?),
        };
        Ok(Written { bound, rows, slots: Some(slots) })
    }

    /// `bound`, kept, whose plan kept `kept` is a point read, run with
    /// `slots` (RULES.md D752).
    pub(super) fn pointed(bound: Arc<BoundWrite>, (kept, reads): (Arc<KeptPhysical>, Arc<[QualifiedName]>), slots: Slots) -> Written {
        Written { bound, rows: ObjectRows::Point(kept, reads, None), slots: Some(slots) }
    }

    /// It, whose plan is a point read, with that read's probe `probe`,
    /// placed with its slots' values already (RULES.md D911).
    #[must_use]
    pub(super) fn probing(mut self, probe: Probe) -> Written {
        if let ObjectRows::Point(_, _, placed) = &mut self.rows {
            *placed = Some(probe);
        }
        self
    }

    /// Its SET values, each a column position and new value (`None` is
    /// NULL), in the order written.
    pub(super) fn set(&self) -> &[(usize, Option<Expr>)] {
        &self.bound.set
    }

    /// `st`, as its plans and expressions are executed in. For a kept plan
    /// it reads its slots' values.
    pub(super) fn db(&self, st: &Arc<State>) -> Db {
        self.slots.as_ref().map_or_else(|| Db::of(st), |slots| Db::slotted(st, Arc::clone(slots)))
    }

    /// Whether row `row` of the object table, a version another
    /// transaction committed after the statement's snapshot, is one it
    /// changes. It is if its views' conditions and its search condition
    /// hold of it [ISO/IEC 9075:1992 §4.28] (RULES.md D29). Its slots are
    /// read by `runner`, which runs it (`db`).
    ///
    /// # Errors
    ///
    /// As `eval_cond` fails.
    pub(in crate::db) fn holds_of(&self, row: &Row, runner: &Runner) -> Result<bool> {
        let LogicalPlan::Filter { cond, .. } = &self.bound.rows else { return Ok(true) };
        Ok(eval_cond(cond, row, runner)? == Truth::True)
    }
}

impl Session {
    /// [X3.135-1986 §8.7] `<insert statement>`. A prepared statement runs
    /// with the plans it keeps (RULES.md D45). It returns the number of rows
    /// it inserted [ISO/IEC 9075:1992 §18.1 GR1e i].
    pub(super) fn insert_statement(
        &self,
        cx: StatementContext<'_>,
        stmt: &InsertStatement,
        params: &Params,
        keeping: Option<&Keeping<'_>>,
    ) -> Result<usize> {
        let (target, query, clocked) = self.insert_bound(cx.st, stmt, params, keeping)?;
        let slots = keeping.and_then(|k| Some(k.slots_of(params.dynamic_slots()?, clocked)));
        let kept = keeping.filter(|_| !clocked).map(|k| (k, params));
        self.insert_rows(cx, (stmt, &target), (query.as_deref(), slots, kept), params)
    }

    /// Inserts the rows of `stmt`, an INSERT into `target` of the rows of
    /// `query`, if it has one, with their slots' values `slots`, as
    /// `insert_statement` inserts them. A compiled program's INSERT, its
    /// target and query kept, inserts them so too (RULES.md D841).
    pub(super) fn insert_rows(
        &self,
        cx: StatementContext<'_>,
        (stmt, target): (&InsertStatement, &Target),
        (query, slots, kept): (Option<&LogicalPlan>, Option<Slots>, Option<(&Keeping<'_>, &Params)>),
        params: &Params,
    ) -> Result<usize> {
        let StatementContext { st, tx } = cx;
        let rows = if let Some(given) = params.given() {
            // [DESIGN] Rows given by column go straight to a group where they may (RULES.md D1148).
            if given::of_parameters(stmt)
                && let Some(n) = self.insert_lanes(cx, target, given, params.load())?
            {
                return Ok(n);
            }
            // [EXTENSION] The rows given it, each its parameters' values (RULES.md D530).
            given::given_rows(st, (stmt, target), given, &Runner::new(st, tx.id))?
        } else if let Some(logical) = query {
            inserted::query_rows((self, cx), target, (logical, slots, kept))?
        } else {
            // [ISO/IEC 9075:1992 §13.8 SR2] VALUES (DEFAULT, ...) gives every
            // column its default, or its generated value.
            let mut one = HeldRows::new(st.list_space());
            one.push(target.candidate(st, Row::new(), &Runner::new(st, tx.id))?)?;
            one
        };
        self.insert_found(cx, target, rows, params.load())
    }

    /// Inserts the candidate rows `rows` of an INSERT into `target`, every
    /// one found, as `insert_statement` inserts them. With `load` they are
    /// that part of a load.
    pub(super) fn insert_found(&self, cx: StatementContext<'_>, target: &Target, rows: HeldRows<Row>, load: Option<Load>) -> Result<usize> {
        let StatementContext { st, tx } = cx;
        let mut effects = self.effects(st);
        // [X3.135-1986 §8.7 GR4] If R is empty, no row is inserted. Its
        // statement-level triggers still execute [ISO/IEC 9075-2:2023 §4.46.2].
        if rows.is_empty() && effects.triggered.is_none() {
            // [EXTENSION] An empty part that ends a load ends the load (RULES.md D532).
            bulk::load::end(st, tx, load)?;
            return Ok(0);
        }
        self.settle_cursors(st, &target.name);
        // [ISO/IEC 9075-2:2023 §15.11 GR4] Its BEFORE triggers fire first.
        let mut rows = effects.before_insert(cx, &target.name, rows)?;
        // [X3.135-1986 §8.7 GR1c] [EXTENSION] Each row goes in its partition (RULES.md D155), a batch at a time where it may (D530).
        bulk::insert_held((st, tx), &target.name, &mut rows, &mut effects, load)?;
        if !target.checks.is_empty() {
            let runner = Runner::new(st, tx.id);
            rows.visit(&mut |row| check_option(&target.checks, [row], ("X3.135-1986 §8.7 GR2", &runner)))?;
        }
        st.end_statement(tx, effects)?;
        self.note_drawn(target.generating.drawn_identity(), &mut rows)?;
        self.note_generated(target.generating.identity_column(), &mut rows)?;
        Ok(rows.len())
    }

    /// The table `stmt` inserts into and the plan of the rows its query
    /// gives, if it has one. A prepared statement has them as it keeps
    /// them, with its slots unfilled, for `query_rows` to read (RULES.md
    /// D45, D610). The last is whether the plan reads the statement's
    /// instant as a slot (RULES.md D613).
    fn insert_bound(
        &self,
        st: &State,
        stmt: &InsertStatement,
        params: &Params,
        keeping: Option<&Keeping<'_>>,
    ) -> Result<(Arc<Target>, Option<Arc<LogicalPlan>>, bool)> {
        if let Some((KeptPlan::Insert(target, query), clocked)) = keeping.map(Keeping::plan_clocked).transpose()?.flatten() {
            // Its defaults are taken again only where one reads the user or
            // the instant. Else the target is as kept, shared (RULES.md D902).
            if target.fixed_defaults() {
                return Ok((target, query, clocked));
            }
            let authorization = self.authorization();
            let target = Arc::unwrap_or_clone(target).refreshed(authorization.of(st.catalog.roles()), self.now.get())?;
            return Ok((Arc::new(target), query, clocked));
        }
        let kept = keeping.map(|_| params.keeping_clocked());
        let binding = kept.as_ref().unwrap_or(params);
        // Run directly, its table is resolved once, and kept while what it was resolved with holds.
        let target = if keeping.is_none() && params.sees_whole() {
            self.insert_target_kept(st, stmt)?
        } else {
            self.insert_target(st, stmt, (binding.noted(), binding.horizon()))?
        };
        let query = match &stmt.source {
            InsertSource::Query(query) => Some(Arc::new(self.insert_query(st, &target, query, binding)?)),
            InsertSource::DefaultValues => None,
        };
        let target = Arc::new(target);
        let Some(k) = keeping else { return Ok((target, query, false)) };
        k.made_clocked((!binding.held()).then(|| KeptPlan::Insert(Arc::clone(&target), query.clone())), binding.clocked())?;
        Ok((target, query, binding.clocked()))
    }

    /// [X3.135-1986 §8.7 SR1 to SR4] The table `stmt` inserts into, which is
    /// not read-only, and its object columns. Through an updatable view they
    /// are its base table's [X3.135-1986 §6.5 GR2]. A view's read of the
    /// statement's instant is noted in `noted`, if given (`Clocked`).
    pub(super) fn insert_target(
        &self,
        st: &State,
        stmt: &InsertStatement,
        (noted, horizon): (Option<&Cell<bool>>, &Horizon),
    ) -> Result<Target> {
        let into = InsertInto {
            table: &stmt.table,
            columns: stmt.columns.as_deref(),
            given: (Inserted::Source(&stmt.source), stmt.overriding),
            rules: &INSERT_RULES,
            horizon,
        };
        self.insert_target_of(st, &into, noted)
    }

    /// The table `into` inserts into, which is not read-only, and its object
    /// columns, as `insert_target` gives them, of an INSERT or of a
    /// MERGE's WHEN NOT MATCHED clause, each citing its own rules.
    pub(super) fn insert_target_of(&self, st: &State, into: &InsertInto<'_>, noted: Option<&Cell<bool>>) -> Result<Target> {
        let authorization = self.authorization();
        insert_target_in(st, into, (authorization.of(st.catalog.roles()), &self.default_schema(), self.now.get()), noted)
    }

    /// [X3.135-1986 §8.7 SR5, SR6] The `<query expression>` `query` of an
    /// INSERT into `target`, bound. Its columns are those of `target`'s
    /// object columns, and NULL and DEFAULT among its values are theirs.
    pub(super) fn bound_insert(&self, st: &State, target: &Target, query: &QueryExpression, params: &Params) -> Result<binder::Bound> {
        let objects = target.objects();
        self.bound(st, params, |bound| binder::bind_insert_query(bound, query, &objects))
    }

    /// The plan of the rows of `query` inserted into `target`, its degree
    /// and its columns' types checked [X3.135-1986 §8.7 SR5, SR6].
    pub(super) fn insert_query(&self, st: &State, target: &Target, query: &QueryExpression, params: &Params) -> Result<LogicalPlan> {
        let bound = self.bound_insert(st, target, query, params)?;
        if bound.columns.len() != target.object.len() {
            let (n, m) = (bound.columns.len(), target.object.len());
            let failed = rule(format!("[X3.135-1986 §8.7 SR5; ISO/IEC 9075:1992 §13.8 SR5] a query of degree {n} for {m} columns"));
            return Err(match degree_at(query, m) {
                Some(at) => failed.or_at(at),
                None => failed,
            });
        }
        // [X3.135-1986 §8.7 SR6] An error is placed at its select list item,
        // if written. A <table value constructor>'s values are checked as bound.
        let written: Vec<usize> = match query.body() {
            QueryExpression::Spec(spec) => match &spec.select_list {
                SelectList::Values(items) => items
                    .iter()
                    .map(|i| if let SelectSublist::Derived(d) = i { Some(d.at) } else { None })
                    .collect::<Option<_>>()
                    .unwrap_or_default(),
                SelectList::Star => Vec::new(),
            },
            QueryExpression::Values(_) | QueryExpression::SetOp(_) | QueryExpression::With(_) | QueryExpression::Ordered(_) => Vec::new(),
        };
        if !matches!(query.body(), QueryExpression::Values(_)) {
            for (n, (out, col)) in bound.columns.iter().zip(target.columns()).enumerate() {
                // [ISO/IEC 9075-2:2023 §9.2 SR3] A value may also be assigned by an appropriate cast.
                if binder::assignment_cast(&*st.catalog, &out.data_type, &col.data_type).is_some() {
                    continue;
                }
                let checked = binder::check_assignment(col, &out.data_type, INSERT_RULE);
                match written.get(n) {
                    Some(&at) => checked.or_at(at)?,
                    None => checked?,
                }
            }
        }
        Ok(bound.plan)
    }
}

/// The object rows of a searched UPDATE or DELETE, found before any is
/// changed [X3.135-1986 §8.5 GR1, §8.12 GR1], held up to MEMORY.WORK_BYTES, the
/// rest spilled (RULES.md D38).
pub(super) fn object_rows(st: &Arc<State>, tx: &Txn, w: Written) -> Result<(Written, HeldRows<(RowId, Row)>)> {
    let db = w.db(st);
    let Written { bound, rows, slots } = w;
    // T is locked to be written. The tables its subqueries read are locked below.
    st.update_lock(tx, &bound.table)?;
    let (logical, kept) = match rows {
        ObjectRows::Bound => (Some(bound.rows.clone()), None),
        ObjectRows::Filled(logical) => (Some(logical), None),
        ObjectRows::Kept(plan, reads, described) => (None, Some((*plan, reads, described))),
        ObjectRows::Point(kept, reads, _) => {
            super::compiled::plans_listed::noted_kept(st, tx.stop.activity(), &kept);
            let entries = pointed::object_row(st, tx, (&bound, &kept, &reads), (&db, slots.as_deref().unwrap_or_default()))?;
            return Ok((Written { bound, rows: ObjectRows::Bound, slots }, entries));
        }
    };
    let reads = match (&logical, &kept) {
        (_, Some((_, reads, _))) => reads.to_vec(),
        (Some(logical), None) => logical.tables(),
        (None, None) => Vec::new(),
    };
    // The tables its condition's and its SET values' subqueries read, the
    // object table among them perhaps [ISO/IEC 9075:1992 §13.7, §13.10,
    // Leveling Rules]. A SET value's subqueries read the same tables
    // filled or not.
    for t in reads.into_iter().chain(bound.set_tables()) {
        st.read_lock(tx, &t)?;
    }
    let (physical, optimized, described) = match (kept, logical) {
        (Some((physical, _, described)), _) => (physical, None, described),
        (None, logical) => {
            let (optimized, _, physical) = plan_written(st, logical.unwrap_or_else(|| bound.rows.clone()));
            (physical, Some(optimized), None)
        }
    };
    // [EXTENSION] The plan its statement found its rows by (RULES.md D2545, D3573, D3578).
    let shown =
        || optimized.as_ref().map_or_else(|| described.as_ref().map(|d| d.plan(st)), |o| Some(super::compiled::described_rows(st, o)));
    super::compiled::plans_listed::noted(st, tx.stop.activity(), &physical, shown);
    let plan = super::explain::analyzing(tx, st, (physical, optimized.as_ref()));
    // [EXTENSION] Its nodes count their progress while its rows are found (RULES.md D2641).
    let _watched = tx.stop.activity().watch(&plan, &st.ran.pace);
    let entries = row_entries(plan, &db, tx.id)?;
    Ok((Written { bound, rows: ObjectRows::Bound, slots }, entries))
}

/// [X3.135-1986 §8.12] Runs the searched UPDATE bound as `w`. It returns
/// the number of rows it updated [ISO/IEC 9075:1992 §18.1 GR1e], none for
/// no data [X3.135-1986 §7.3 GR3a iv]. What it did is noted in `effects`,
/// and the statement is not yet ended. It returns `None` if it found no row
/// and no trigger may fire, so nothing is to be checked.
pub(super) fn update_rows(cx: StatementContext<'_>, w: Written, effects: &mut Effects<'_>) -> Result<Option<usize>> {
    let StatementContext { st, tx } = cx;
    let (w, objects) = object_rows(st, tx, w)?;
    if objects.is_empty() && effects.triggered.is_none() {
        return Ok(None);
    }
    let columns = set_columns(&w);
    // [DESIGN] RULES.md D452. Increments are reserved, and the rows left unwritten.
    let escrow = super::escrow::escrow_of(st, tx, &w, effects);
    let hosted = Hosted::in_db(effects.host, cx, &w.db(st));
    let runner = hosted.runner();
    let mut leftovers = portion::Leftovers::of(st, &w)?;
    let changes = super::assignment::changes_of(st, &w, objects, (effects, &hosted))?;
    // [ISO/IEC 9075-2:2023 §15.14 GR5] Its BEFORE triggers fire first.
    let mut changes = effects.before_update(cx, (&w.bound.table, &columns), changes)?;
    // A row another transaction changed is written in the version it
    // committed, if it is still one to change, its values computed from it.
    let mut again: HashMap<RowId, Option<Row>> = HashMap::new();
    // What its writes need of its table, found once (RULES.md D872).
    let writing = st.writing(&w.bound.table)?;
    changes.visit(&mut |(id, seen, new)| {
        if let Some(guarded) = escrow
            && let Some(deltas) = super::escrow::deltas(&w, (seen, new), &hosted)?
            && st.reserve_row(tx, (&w.bound.table, *id), (seen, &deltas, guarded))?
        {
            // [DESIGN] RULES.md D849. Its delta table's row shows none of
            // the columns added to.
            return effects.reserved(&w.bound.table, new);
        }
        // [EXTENSION] A row whose key moves goes to another partition (RULES.md D155).
        if st.moves((&w.bound.named, &w.bound.table), new)? {
            return super::partitions::move_row(cx, (&w, runner), (*id, new), (effects, &mut again));
        }
        let mut recomputed = None;
        let mut recheck = |newest: &Row| {
            if !w.holds_of(newest, runner)? {
                return Ok(Again::Skip);
            }
            let row = candidate(&w, newest, ("ISO/IEC 9075:1992 §13.10 GR8", &hosted))?;
            recomputed = Some(row.clone());
            Ok(Again::Update(row))
        };
        match st.rewrite_row_in(tx, (&writing, *id), Some(new), &mut recheck)? {
            Some(old) => {
                leftovers.keep(st, &w, &old, &hosted)?;
                effects.updated(&w.bound.table, *id, (old, recomputed.as_ref().unwrap_or(new)), &columns)?;
                if let Some(row) = recomputed {
                    again.insert(*id, Some(row));
                }
            }
            None => {
                again.insert(*id, None);
            }
        }
        Ok(())
    })?;
    checked_again(&w, &mut changes, &again, runner)?;
    leftovers.insert(cx, &w, effects).map(|()| Some(changes.len().saturating_sub(again.values().filter(|r| r.is_none()).count())))
}

/// [X3.135-1986 §8.12 GR4] Checks, for the UPDATE `w` through a view WITH
/// CHECK OPTION, that each row of `changes` it wrote is one of the view's.
/// A row written over another's commit is checked as `again` holds it.
fn checked_again(
    w: &Written,
    changes: &mut HeldRows<(RowId, Row, Row)>,
    again: &HashMap<RowId, Option<Row>>,
    runner: &Runner,
) -> Result<()> {
    if w.bound.checks.is_empty() {
        return Ok(());
    }
    let checked = |row: &Row| check_option(&w.bound.checks, [row], ("X3.135-1986 §8.12 GR4", runner));
    changes.visit(&mut |(id, _, new)| match again.get(id) {
        Some(None) => Ok(()),
        Some(Some(row)) => checked(row),
        None => checked(new),
    })
}
