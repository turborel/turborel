//! \[DESIGN\] A change of a compiled program run straight on its table
//! (RULES.md D841). It is a searched UPDATE or DELETE by a whole unique
//! key, alone or as the statement of a SELECT ... INTO's FINAL, NEW or OLD
//! TABLE. Or it is an INSERT of the rows of a query (RULES.md D901).
//!
//! A change runs the general path first, which keeps its plans (D406,
//! D792, D793). Once they are kept in a shape it may take, it runs with
//! them and skips the statement's parse, binding and wrapping. Its rows
//! are written by the general path's write functions, so its semantics
//! stay the general path's (D422, D452, D752). A change that a trigger may
//! see, of a view, of a typed or partitioned table, or with XML options in
//! scope always runs the general path.

mod read;

use std::borrow::Cow;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, OnceLock};

use super::super::super::super::delta::Collector;
use super::super::super::super::integrity::Straight;
use super::super::super::super::prepared::KeptPlan;
use super::super::super::super::write::{Pointed, Target, Written, delete_rows, point_change, update_rows};
use super::super::super::super::{Completion, Session, State};
use super::evaluated::store_row;
use super::folded::Folded;
use super::run::Exec;
use super::valued::Stores;
use crate::ast::{DeltaResult, InsertSource, InsertStatement, QueryExpression, SqlStatement, TableReference};
use crate::catalog::QualifiedName;
use crate::error::{Code, Result, fail};
use crate::exec::{Framed, Host, eval};
use crate::logical::{Contained, Expr, LogicalPlan, expr_columns};
use crate::storage::Row;
use crate::txn::escrow::bit;
use crate::value::Value;

/// \[DESIGN\] How many runs of the general path a change waits for its
/// plans to be kept in a shape it may take, before it runs the general
/// path for good. Its first run keeps its plans, or its second does if
/// the first noted it ran with a value it holds.
const TRIES: u8 = 3;

/// A change of a compiled program, and how it runs once its plans show.
#[derive(Debug)]
pub(in crate::db) struct Change {
    shape: Shape,
    direct: OnceLock<Option<Direct>>,
    tries: AtomicU8,
}

/// What a change is, as written.
#[derive(Debug, Clone, Copy)]
enum Shape {
    /// A searched UPDATE, or DELETE if `delete`. `delta` is the result of
    /// the SELECT ... INTO's delta table it is the statement of, if any.
    Searched { delete: bool, delta: Option<DeltaResult> },
    /// An INSERT of a query.
    Insert,
}

/// A change as it runs straight on its table.
#[derive(Debug)]
enum Direct {
    Searched(Box<Searched>),
    Insert(Box<Inserted>),
}

/// A searched UPDATE or DELETE by a whole unique key, with what it takes
/// of its kept plans.
#[derive(Debug)]
struct Searched {
    delete: bool,
    /// The base table it changes.
    table: QualifiedName,
    /// For a SELECT ... INTO's delta table, its result, its select list
    /// over the delta table's row, and where its targets store.
    delta: Option<(DeltaResult, Vec<Expr>, Stores)>,
    /// The constraints its statement checks of the row it writes, if they
    /// are all it checks, so it may write that row straight.
    straight: Option<Straight>,
    /// The columns of the delta table's row its select list reads, a bit
    /// a column, 0 if none. An increment of a column it does not read may
    /// be reserved (RULES.md D849).
    shown: u64,
    /// The set functions its query folds over the delta table's rows, if
    /// it has any. Its select list is then over their values (`folded.rs`).
    fold: Option<Folded>,
}

/// An INSERT of the rows of a query, VALUES or a query specification,
/// with its kept target and query.
#[derive(Debug)]
struct Inserted {
    target: Arc<Target>,
    query: Arc<LogicalPlan>,
    clocked: bool,
    /// The constraints its statement checks of each row it inserts, if it
    /// may write its rows straight.
    straight: Option<Straight>,
    /// Whether its target's defaults are those of every execution
    /// (`Target::fixed_defaults`), so each takes the target as kept.
    fixed: bool,
}

impl Change {
    /// The change `stmt` is, if it is of a shape that may run straight on
    /// its table.
    pub(in crate::db) fn of(stmt: &SqlStatement) -> Option<Change> {
        let shape = shape_of(stmt)?;
        Some(Change { shape, direct: OnceLock::new(), tries: AtomicU8::new(0) })
    }

    /// `contained`, this change, run straight on its table by `exec`, if
    /// its plans are kept in a shape it may take and the frame's values
    /// place its probe. None if it is to run the general path.
    ///
    /// # Errors
    ///
    /// The statement's, as the general path raises them.
    pub(super) fn run(&self, exec: &mut Exec<'_>, contained: &Contained) -> Result<Option<Completion>> {
        match self.direct.get() {
            Some(Some(Direct::Searched(s))) => searched(exec, contained, s),
            Some(Some(Direct::Insert(i))) => inserted(exec, contained, i),
            Some(None) | None => Ok(None),
        }
    }

    /// After a run of the general path of `contained`, notes whether its
    /// plans are now kept in a shape this change may take. Once it has
    /// waited `TRIES` runs, it runs the general path for good.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a lock is poisoned.
    pub(super) fn learn(&self, exec: &Exec<'_>, contained: &Contained) -> Result<()> {
        if self.direct.get().is_some() {
            return Ok(());
        }
        let found = direct_of(exec, contained, self.shape)?;
        if found.is_some() || self.tries.fetch_add(1, Ordering::Relaxed).saturating_add(1) >= TRIES {
            let _ = self.direct.set(found);
        }
        Ok(())
    }
}

/// The shape of `stmt`, if it may run straight on its table.
fn shape_of(stmt: &SqlStatement) -> Option<Shape> {
    if stmt.xml_options().is_some() {
        return None;
    }
    if let SqlStatement::UpdateSearched { portion: None, .. } = stmt {
        return Some(Shape::Searched { delete: false, delta: None });
    }
    if let SqlStatement::DeleteSearched { portion: None, .. } = stmt {
        return Some(Shape::Searched { delete: true, delta: None });
    }
    if let SqlStatement::Insert(ins) = stmt {
        return inserts_values(ins).then_some(Shape::Insert);
    }
    let SqlStatement::Select { query, .. } = stmt else { return None };
    let [TableReference::Delta(d)] = query.table_expression.from.as_slice() else { return None };
    let te = &query.table_expression;
    let plain = te.where_clause.is_none() && te.group_by.is_none() && te.having.is_none() && d.statement.xml_options().is_none();
    let update = matches!(&*d.statement, SqlStatement::UpdateSearched { portion: None, .. });
    let delete = matches!(&*d.statement, SqlStatement::DeleteSearched { portion: None, .. });
    let fits = match d.result {
        DeltaResult::Final | DeltaResult::New => update,
        DeltaResult::Old => delete,
    };
    (plain && fits).then_some(Shape::Searched { delete, delta: Some(d.result) })
}

/// Whether `ins` inserts the rows of a query that reads no delta table,
/// VALUES or a query specification.
fn inserts_values(ins: &InsertStatement) -> bool {
    let InsertSource::Query(q) = &ins.source else { return false };
    matches!(q.body(), QueryExpression::Values(_) | QueryExpression::Spec(_)) && q.deltas().is_empty()
}

/// Whether no trigger is on a table that a change of `table`, or its
/// referential actions, may write.
fn untriggered(st: &State, table: &QualifiedName) -> bool {
    !st.catalog.any_triggers() || st.written_by(table).iter().all(|t| st.catalog.triggers_on(t).is_empty())
}

/// Whether `table` is a base table a change may write straight. It must
/// be neither typed nor partitioned, with no trigger on what it may write.
fn plain_table(st: &State, table: &QualifiedName) -> bool {
    let Some(desc) = st.catalog.table(table) else { return false };
    desc.typed.is_none() && !st.catalog.partitioning().is_partitioned(table) && untriggered(st, table)
}

/// \[EXTENSION\] Whether `stmt`, a procedure's statement changing the
/// base table `table` named as `named`, is of a shape a compiled program
/// may run straight once its plans are kept. `direct_of` makes the final
/// judgement from the plans. EXPLAIN shows this (RULES.md D980).
pub(in crate::db) fn runs_straight(st: &State, stmt: &SqlStatement, (named, table): (&QualifiedName, &QualifiedName)) -> bool {
    shape_of(stmt).is_some() && named == table && plain_table(st, table)
}

/// How `contained`, of shape `shape`, runs straight, from the plans the
/// general path kept of it. None if they are not kept so.
fn direct_of(exec: &Exec<'_>, contained: &Contained, shape: Shape) -> Result<Option<Direct>> {
    let (session, st) = (exec.session, exec.cx.st);
    let Some((plans, delta_query)) = exec.kept.plans_of(contained) else { return Ok(None) };
    let keeping = session.keeping(st, plans);
    let Shape::Searched { delete, delta } = shape else {
        let Some((KeptPlan::Insert(target, Some(query)), clocked)) = keeping.plan_clocked()? else { return Ok(None) };
        if !plain_table(st, target.name()) || named_view(exec, contained) {
            return Ok(None);
        }
        let (straight, fixed) = (target.straight(st), target.fixed_defaults());
        return Ok(Some(Direct::Insert(Box::new(Inserted { target, query, clocked, straight, fixed }))));
    };
    let Some(bound) = keeping.kept_write()? else { return Ok(None) };
    if bound.named != bound.table || !plain_table(st, &bound.table) {
        return Ok(None);
    }
    let (table, straight) = (bound.table.clone(), st.straight(&bound, delete));
    let Some(result) = delta else {
        return Ok(Some(Direct::Searched(Box::new(Searched { delete, table, delta: None, straight, shown: 0, fold: None }))));
    };
    let Some(KeptPlan::Query(_, plan)) = keeping.querying(Some(delta_query)).query().map(|q| q.plan()).transpose()?.flatten() else {
        return Ok(None);
    };
    let SqlStatement::Select { targets, .. } = contained.statement() else { return Ok(None) };
    // A select list over the delta table's row, or over the values of
    // the set functions folded over its rows (RULES.md D933).
    let (outputs, fold) = match (outputs_of(&plan), Folded::of(&plan)) {
        (Some(outputs), _) => (outputs, None),
        (None, Some((outputs, fold))) => (outputs, Some(fold)),
        (None, None) => return Ok(None),
    };
    let stores = Stores::of_specs(targets, &contained.scope);
    let shown = shown_of(fold.as_ref().map_or(&outputs, Folded::read));
    Ok(Some(Direct::Searched(Box::new(Searched { delete, table, delta: Some((result, outputs, stores)), straight, shown, fold }))))
}

/// The columns of the delta table's row `outputs` read, a bit a column.
fn shown_of(outputs: &[Expr]) -> u64 {
    let mut read = Vec::new();
    for e in outputs {
        expr_columns(e, &mut read);
    }
    read.into_iter().fold(0, |mask, c| mask | bit(c))
}

/// Whether the INSERT `contained` names a view, whose INSTEAD OF trigger
/// may take it.
fn named_view(exec: &Exec<'_>, contained: &Contained) -> bool {
    let SqlStatement::Insert(ins) = contained.statement() else { return true };
    let name = crate::binder::qualify(&ins.table, &exec.session.default_schema());
    exec.cx.st.catalog.table(&name).is_none()
}

/// The select list of a query over its delta table alone, as expressions
/// over the delta table's row, each reading nothing but it. None if the
/// query is of another shape.
fn outputs_of(plan: &LogicalPlan) -> Option<Vec<Expr>> {
    let LogicalPlan::Project { exprs, input } = plan else { return None };
    let outputs = match transition_columns(input)? {
        Read::Whole => exprs.clone(),
        Read::Columns(columns) => exprs.iter().map(|e| remapped(e.clone(), &columns)).collect::<Option<Vec<Expr>>>()?,
    };
    outputs.iter().all(Expr::reads_nothing).then_some(outputs)
}

/// How a plan reads a delta table.
pub(super) enum Read {
    /// As the delta table's row itself.
    Whole,
    /// As a projection of the delta table's plain columns, each by its
    /// place in the delta table's row.
    Columns(Vec<usize>),
}

/// How `input` reads a delta table. None if it is of another shape.
pub(super) fn transition_columns(input: &LogicalPlan) -> Option<Read> {
    if let LogicalPlan::Transition { .. } = input {
        return Some(Read::Whole);
    }
    let LogicalPlan::Project { exprs: inner, input } = input else { return None };
    let LogicalPlan::Transition { .. } = &**input else { return None };
    inner.iter().map(|e| if let Expr::Column(c) = e { Some(*c) } else { None }).collect::<Option<Vec<usize>>>().map(Read::Columns)
}

/// `e`, over a row whose column `i` is column `columns[i]` of the delta
/// table's, as an expression over the delta table's row. None if it reads
/// a column the row has not.
pub(super) fn remapped(e: Expr, columns: &[usize]) -> Option<Expr> {
    let missing = std::cell::Cell::new(false);
    let mapped = remap(e, columns, &missing);
    (!missing.get()).then_some(mapped)
}

/// `remapped`'s work, a column it cannot place noted in `missing`.
fn remap(e: Expr, columns: &[usize], missing: &std::cell::Cell<bool>) -> Expr {
    if let Expr::Column(c) = e {
        return columns.get(c).map_or_else(
            || {
                missing.set(true);
                Expr::Column(c)
            },
            |&k| Expr::Column(k),
        );
    }
    e.map_children(&mut |child| remap(child, columns, missing))
}

/// `contained`, the searched change `s`, run straight on its table. Its
/// row is written straight if its plan is a point read and its constraints
/// allow (`write/direct.rs`), else by the write functions.
fn searched(exec: &mut Exec<'_>, contained: &Contained, s: &Searched) -> Result<Option<Completion>> {
    let (session, cx) = (exec.session, exec.cx);
    let Some((plans, _)) = exec.kept.plans_of(contained) else { return Ok(None) };
    exec.frame.set_routine(Arc::clone(&contained.scope));
    exec.host.fresh(cx.tx)?;
    session.may_run(cx.st, change_of(contained.statement()))?;
    let keeping = session.keeping(cx.st, plans);
    let Some(mut w) = keeping.written_kept(exec.frame.dynamic_slots().unwrap_or_default())? else { return Ok(None) };
    if w.bound.table != s.table {
        return Ok(None);
    }
    if let (Some(straight), false) = (&s.straight, session.delta_open()) {
        let ran = {
            let _compiling = session.compiling(cx.st, cx.tx.id);
            session.settle_cursors(cx.st, &s.table);
            // What its select list, or the arguments of the set functions
            // folded under it, read of the row at this execution (D918,
            // D933). A folded select list reads the row of the functions'
            // values, not the delta table's.
            let over = s.fold.as_ref().map(Folded::read).or_else(|| s.delta.as_ref().map(|(_, outputs, _)| outputs.as_slice()));
            let read = over.map_or(0, |over| read::read_now(over, exec.frame.dynamic_values()));
            point_change((session, cx), (w, straight, s.delete, (s.shown, read)))?
        };
        match ran {
            Ok(pointed) => return pointed_done(exec, contained, s, pointed).map(Some),
            Err(back) => w = back,
        }
    }
    collected(exec, contained, s, w).map(Some)
}

/// `contained`, the searched change `s`, its plans kept `w`, run by the
/// write functions, its delta table's rows collected as they write them.
fn collected(exec: &mut Exec<'_>, contained: &Contained, s: &Searched, w: Written) -> Result<Completion> {
    let (session, cx) = (exec.session, exec.cx);
    let collector = s.delta.as_ref().map(|(result, _, _)| Collector::of_base(cx.st, &s.table, (*result, Some(s.shown))));
    let outer = collector.clone().map(|c| session.delta_replaced(Some(c)));
    let ran = (|| {
        let _compiling = session.compiling(cx.st, cx.tx.id);
        session.settle_cursors(cx.st, &s.table);
        let mut effects = session.effects(cx.st);
        let done = if s.delete { delete_rows(cx, w, &mut effects)? } else { update_rows(cx, w, &mut effects)? };
        if done.is_some() {
            cx.st.end_statement(cx.tx, effects)?;
        }
        Ok(session.affected(done.unwrap_or(0)))
    })();
    if let Some(outer) = outer {
        session.delta_replaced(outer);
    }
    let done = ran?;
    let (Some((_, outputs, stores)), Some(collector)) = (&s.delta, collector) else { return Ok(done) };
    if let Some(fold) = &s.fold {
        let row = fold.row(exec, |each| collector.taken(exec.cx.st).visit(each))?;
        return selected(exec, contained, (outputs, stores), &[row]);
    }
    let mut rows: Vec<Row> = Vec::with_capacity(2);
    collector.taken(exec.cx.st).visit(&mut |row| {
        if rows.len() < 2 {
            rows.push(row.clone());
        }
        Ok(())
    })?;
    selected(exec, contained, (outputs, stores), &rows)
}

/// What the point change `s` did, `pointed`. Gives the rows it wrote. For
/// a delta table, its row is selected as its collector would show it.
fn pointed_done(exec: &mut Exec<'_>, contained: &Contained, s: &Searched, pointed: Pointed) -> Result<Completion> {
    let wrote = match pointed {
        Pointed::Unfound | Pointed::Wrote(None) => None,
        Pointed::Wrote(Some(rows)) => Some(rows),
    };
    let done = exec.session.affected(usize::from(wrote.is_some()));
    let Some((result, outputs, stores)) = &s.delta else { return Ok(done) };
    let row = wrote.and_then(|(old, new)| match result {
        DeltaResult::Old => Some(old),
        DeltaResult::New | DeltaResult::Final => new,
    });
    // [ISO/IEC 9075-2:2023 §7.6 GR5] The row as the base table's columns
    // show it.
    let width = exec.cx.st.catalog.table(&s.table).map_or(0, |t| t.columns.len());
    let shown: Vec<Row> = row
        .into_iter()
        .map(|mut r| {
            r.resize(width, Value::Null);
            r
        })
        .collect();
    if let Some(fold) = &s.fold {
        let folded = fold.row(exec, |each| shown.iter().try_for_each(each))?;
        return selected(exec, contained, (outputs, stores), &[folded]);
    }
    selected(exec, contained, (outputs, stores), &shown)
}

/// The statement whose rows `stmt` changes. For a SELECT ... INTO of a
/// delta table it is the delta table's statement, else `stmt` itself.
fn change_of(stmt: &SqlStatement) -> &SqlStatement {
    if let SqlStatement::Select { query, .. } = stmt
        && let [TableReference::Delta(d)] = query.table_expression.from.as_slice()
    {
        return &d.statement;
    }
    stmt
}

/// [X3.135-1986 §8.10] SELECT ... INTO of the delta table's rows `rows`,
/// the first two at most. Of one row, its select list `outputs` is
/// assigned to its targets. Of none, no data. Of more than one, SQLSTATE
/// 21000.
fn selected(exec: &mut Exec<'_>, contained: &Contained, (outputs, stores): (&[Expr], &Stores), rows: &[Row]) -> Result<Completion> {
    // The select list reads the frame's variables and parameters as slots.
    let framed = Framed { inner: &exec.hosted, frame: exec.frame.dynamic_values(), outer: &[] };
    let mut values: Vec<Row> =
        rows.iter().map(|row| outputs.iter().map(|e| eval(e, row, &framed)).collect::<Result<Row>>()).collect::<Result<_>>()?;
    let SqlStatement::Select { targets, .. } = contained.statement() else { return Ok(Completion::Success) };
    match values.as_mut_slice() {
        [] => Ok(Completion::NoData),
        [row] => {
            exec.host.present(row);
            store_row(exec.frame, std::mem::take(row), (targets, stores))
        }
        [_, _, ..] => fail(Code::Cardinality, "[X3.135-1986 §8.10 GR2] the result has more than one row"),
    }
}

/// `contained`, the INSERT `i`, run with its kept target and query.
fn inserted(exec: &mut Exec<'_>, contained: &Contained, i: &Inserted) -> Result<Option<Completion>> {
    let (session, cx) = (exec.session, exec.cx);
    let SqlStatement::Insert(stmt) = contained.statement() else { return Ok(None) };
    let Some((plans, _)) = exec.kept.plans_of(contained) else { return Ok(None) };
    if exec.frame.given().is_some() || exec.frame.load().is_some() {
        return Ok(None);
    }
    exec.frame.set_routine(Arc::clone(&contained.scope));
    exec.host.fresh(cx.tx)?;
    session.may_run(cx.st, contained.statement())?;
    let authorization = session.authorization();
    // Its defaults are taken again only where one reads the user or the
    // instant. Else the target is as kept, not copied.
    let target = if i.fixed {
        Cow::Borrowed(&*i.target)
    } else {
        Cow::Owned(Target::clone(&i.target).refreshed(authorization.of(cx.st.catalog.roles()), session.now.get())?)
    };
    let keeping = session.keeping(cx.st, plans);
    let slots = exec.frame.dynamic_slots().map(|s| keeping.slots_of(s, i.clocked));
    let _compiling = session.compiling(cx.st, cx.tx.id);
    let kept = (!i.clocked).then_some((&keeping, &*exec.frame));
    let n = if let (Some(straight), false) = (&i.straight, session.delta_open()) {
        session.insert_straight(cx, (&*target, straight), (&i.query, slots, kept))?
    } else {
        session.insert_rows(cx, (stmt, &*target), (Some(&*i.query), slots, kept), exec.frame)?
    };
    Ok(Some(session.affected(n)))
}

/// Whether `session` runs a procedure's body compiled
/// (EXECUTOR.COMPILED_PROCEDURES, RULES.md D841). It never does while a
/// debugger is attached, because compiled code does not pause (RULES.md
/// D1006).
pub(in crate::db) fn compiled_procedures(st: &State, session: &Session) -> bool {
    !session.stop.debugged().on() && st.settings.is_on_for(crate::settings::executor::COMPILED_PROCEDURES, &session.own.borrow())
}

#[cfg(test)]
mod tests;
