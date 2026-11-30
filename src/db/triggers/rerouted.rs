//! [ISO/IEC 9075-2:2023 §15.10, §15.13, §15.16] (Feature T213) An INSERT,
//! searched UPDATE or searched DELETE of a view with an INSTEAD OF trigger
//! for its event. No row of the view's tables is written. Its trigger is
//! executed in place of that, for the state change of the rows the
//! statement would change.
//!
//! The view's rows are read as its owner reads them, its query bound where
//! it was defined. The statement's WHERE and SET values are then bound
//! over those rows, read as a transition table of the view's name and
//! columns, as the statement's user binds them. So a table they read
//! besides needs that user's privileges. The user holds DELETE, or UPDATE
//! or INSERT on each column named, on the view [§14.9 AR1, §14.11 AR1,
//! §14.14 AR1], and SELECT on it if a WHERE clause is written. No CHECK
//! OPTION applies [§11.49 SR15c, SR15d]. ROW_COUNT counts the transitions.
//!
//! A column an INSERT does not name, or that SET gives DEFAULT, takes the
//! default of its counterpart column [§11.5 GR3d, §14.11 GR7a, §15.12 GR2b
//! iii 1] (`binder::defaulted_columns`). An INSERT into an updatable view
//! over one with an INSERT trigger (`routed.rs`) gives that trigger each
//! row of the view named as a row of the view under it [§15.12 GR2b iii].
//! The columns the view named lacks take their defaults, as do the columns
//! an INSERT does not name. An UPDATE or DELETE of such a view is decided
//! over its base table's rows (`searched_instead`).

use std::sync::Arc;

use super::super::defaults::default_value;
use super::super::{Session, State, StatementContext, plan, rule};
use super::changes::Event;
use super::routed::{instead_for, updatable};
use crate::ast::{
    ColumnSpecification, InsertSource, InsertStatement, NamedTable, QuerySpecification, SearchCondition, SelectItem, SelectList,
    SelectSublist, SetClause, SqlStatement, TableExpression, TableName, TableReference, UpdateSource, ValueExpression,
};
use crate::binder::{Context, ObjectColumn, bind_insert_query, bind_select, defaulted_columns, qualify};
use crate::catalog::{Actions, ColumnDesc, Principal, ViewDesc, Who, applicable, owner_of};
use crate::error::{Code, Result, SqlError, Subject};
use crate::exec::{HeldRows, TransitionRows, execute};
use crate::logical::LogicalPlan;
use crate::params::{Params, Transitions};
use crate::storage::{Row, RowId};
use crate::value::{Value, assign};

/// The rule store assignment to a view's column cites.
const STORED: &str = "ISO/IEC 9075-2:2023 §15.13 GR1";

/// The rule that each column an INSERT's column list names identifies a
/// column of its table.
const INSERT_COLUMN: &str = "X3.135-1986 §8.7 SR3";

/// The rule that each object column of a searched UPDATE identifies a
/// column of its table.
pub(super) const UPDATE_COLUMN: &str = "X3.135-1986 §8.12 SR4";

impl Session {
    /// [ISO/IEC 9075-2:2023 §15.10, §15.13, §15.16] `stmt`, in `cx` with
    /// `params`, if it inserts into, updates or deletes from a view with an
    /// INSTEAD OF trigger for its event. That trigger is executed in place
    /// of it, and it gives how many rows the statement would have changed.
    /// It gives `None` for any other statement.
    ///
    /// # Errors
    ///
    /// SQLCODE -104 for a privilege the user lacks; -103 for a SET clause
    /// of no column of the view, or of one twice; any error of the reads,
    /// the binding or the trigger.
    pub(in crate::db) fn instead_of(&self, cx: StatementContext<'_>, stmt: &SqlStatement, params: &Params) -> Result<Option<usize>> {
        if !cx.st.catalog.any_triggers() {
            return Ok(None);
        }
        let Some((table, event)) = target(stmt) else { return Ok(None) };
        let name = qualify(table, &self.default_schema());
        let (Some(view), Some(instead)) = (cx.st.catalog.view(&name).cloned(), instead_for(cx.st, &name, event)) else {
            return Ok(None);
        };
        if params.given().is_some() {
            return Err(crate::db::write::not_given());
        }
        // [§15.15 GR3c iv 2, §15.9] An UPDATE or DELETE of a view under the
        // one named is decided over the base table's rows (`searched_instead`).
        if instead.view != name && event != Event::Insert {
            return Ok(None);
        }
        let transitions = if let SqlStatement::Insert(i) = stmt {
            let rows = self.inserted_rows(cx, (&view, i), params)?;
            // [§15.12 GR2b iii] Each row of the view named is a row of the
            // view under it, with its other columns their defaults.
            let defaults = if instead.view == name { Vec::new() } else { self.view_defaults(cx.st, &instead.view)? };
            let mut under = HeldRows::new(cx.st.list_space());
            for row in rows {
                let (id, old, new) = row?;
                under.push((id, old, instead.of_named(new, &defaults)))?;
            }
            under
        } else if let SqlStatement::UpdateSearched { set, where_clause, .. } = stmt {
            self.changed_rows(cx, (&view, set), (where_clause.as_ref(), params))?
        } else if let SqlStatement::DeleteSearched { where_clause, .. } = stmt {
            self.changed_rows(cx, (&view, &[]), (where_clause.as_ref(), params))?
        } else {
            return Ok(None);
        };
        let count = transitions.len();
        self.execute_trigger(cx, &instead.trigger, transitions)?;
        Ok(Some(count))
    }

    /// [ISO/IEC 9075-2:2023 §15.13, §15.16] The transitions of an UPDATE
    /// of `view` by `set`, or of a DELETE if `set` is empty, of the rows
    /// `where_clause` chooses, bound with `params`.
    fn changed_rows(
        &self,
        cx: StatementContext<'_>,
        (view, set): (&ViewDesc, &[SetClause]),
        (where_clause, params): (Option<&SearchCondition>, &Params),
    ) -> Result<HeldRows<(RowId, Row, Row)>> {
        let authorization = self.authorization();
        let set = &super::mutated::unmutated(cx.st, view, set)?;
        let (spec, columns) = changed_spec(cx.st, authorization.of(cx.st.catalog.roles()).cell, (view, set, where_clause))?;
        let rows = view_rows(cx, view)?;
        let over = params.clone().with_transitions(Arc::new(read_as(view, rows, params)));
        let bound = self.bound(cx.st, &over, |b| bind_select(b, &spec))?;
        let width = view.columns.len();
        // [§11.5 GR3d] SET C = DEFAULT gives C its counterpart's default.
        let defaults =
            if set.iter().any(|s| matches!(s.value, UpdateSource::Default)) { self.view_defaults(cx.st, &view.name)? } else { Vec::new() };
        let mut out = HeldRows::new(cx.st.list_space());
        for read in run(cx, bound.plan)? {
            let read = read?;
            let old: Row = read.get(..width).map(<[Value]>::to_vec).unwrap_or_default();
            let values = (read.get(width..).unwrap_or_default(), defaults.as_slice());
            let new = if set.is_empty() { Row::new() } else { replaced(view, &old, (set, &columns), values)? };
            out.push((0, old, new))?;
        }
        Ok(out)
    }

    /// [ISO/IEC 9075-2:2023 §15.10] The transitions of the INSERT `i` into
    /// `view`. Each is a row its query gives, in the view's columns, with
    /// the default of each it does not name [§11.5 GR3d].
    fn inserted_rows(
        &self,
        cx: StatementContext<'_>,
        (view, i): (&ViewDesc, &InsertStatement),
        params: &Params,
    ) -> Result<HeldRows<(RowId, Row, Row)>> {
        let authorization = self.authorization();
        let user = authorization.of(cx.st.catalog.roles());
        let columns = defaulted_columns(cx.st, &view.name, user)?;
        let defaults = self.defaults_of(user, &columns)?;
        let (named, objects) = inserted_objects(cx.st, user.cell, (view, i), (&columns, &defaults))?;
        let mut out = HeldRows::new(cx.st.list_space());
        let InsertSource::Query(q) = &i.source else {
            out.push((0, Row::new(), defaults))?;
            return Ok(out);
        };
        let bound = self.bound(cx.st, params, |b| bind_insert_query(b, q, &objects))?;
        for read in run(cx, bound.plan)? {
            let mut new = defaults.clone();
            for (&k, v) in named.iter().zip(read?) {
                let (Some(slot), Some(c)) = (new.get_mut(k), view.columns.get(k)) else { continue };
                *slot = assign(v, &c.data_type, STORED)?;
            }
            out.push((0, Row::new(), new))?;
        }
        Ok(out)
    }

    /// [ISO/IEC 9075-2:2023 §11.5 GR3d] The default of each column of view
    /// `name`, of this statement.
    ///
    /// # Errors
    ///
    /// The view does not bind, or a default does not fit its column.
    pub(in crate::db) fn view_defaults(&self, st: &State, name: &crate::catalog::QualifiedName) -> Result<Row> {
        let authorization = self.authorization();
        let user = authorization.of(st.catalog.roles());
        self.defaults_of(user, &defaulted_columns(st, name, user)?)
    }

    /// The default value of each of `columns`, of this statement, `user`'s,
    /// at its instant.
    fn defaults_of(&self, user: Principal<'_>, columns: &[ColumnDesc]) -> Result<Row> {
        let now = self.now.get();
        columns.iter().map(|c| default_value(c, user, now)).collect()
    }
}

/// [ISO/IEC 9075-2:2023 §15.13, §15.16] The query of an UPDATE of `view`
/// by `set`, or of a DELETE if `set` is empty, where `where_clause`, by
/// `user`. It reads the view's rows and its SET values over the rows it
/// chooses, and it comes with the columns it assigns. `user` holds UPDATE
/// on each, or DELETE, on the view, and SELECT if a WHERE clause is
/// written.
fn changed_spec(
    st: &State,
    user: Who<'_>,
    (view, set, where_clause): (&ViewDesc, &[SetClause], Option<&SearchCondition>),
) -> Result<(QuerySpecification, Vec<usize>)> {
    let columns = set_columns(view, set)?;
    let wanted = if set.is_empty() {
        Actions { delete: true, select: where_clause.is_some(), ..Actions::default() }
    } else {
        Actions { update: columns.iter().copied().collect(), select: where_clause.is_some(), ..Actions::default() }
    };
    held(st, user, view, &wanted)?;
    let mut items: Vec<SelectSublist> = view.columns.iter().map(|c| item(column(&c.name))).collect();
    items.extend(set.iter().filter_map(|s| if let UpdateSource::Value(v) = &s.value { Some(item(v.clone())) } else { None }));
    Ok((query(&view.name.ident, SelectList::Values(items), where_clause.cloned()), columns))
}

/// [ISO/IEC 9075-2:2023 §15.10] The columns the INSERT `i` into `view` by
/// `user` names, by their positions, and each as the binder takes it. The
/// binder's column is of `columns`, the view's, with its value of
/// `defaults` if given [§11.5 GR3d]. `user` holds INSERT on each.
fn inserted_objects(
    st: &State,
    user: Who<'_>,
    (view, i): (&ViewDesc, &InsertStatement),
    (columns, defaults): (&[ColumnDesc], &[Value]),
) -> Result<(Vec<usize>, Vec<ObjectColumn>)> {
    let named: Vec<usize> = match &i.columns {
        None => (0..view.columns.len()).collect(),
        Some(list) => list.iter().map(|c| column_of(view, &c.name, INSERT_COLUMN)).collect::<Result<_>>()?,
    };
    held(st, user, view, &Actions { insert: named.iter().copied().collect(), ..Actions::default() })?;
    let objects = named
        .iter()
        .filter_map(|&k| {
            Some(ObjectColumn { desc: columns.get(k)?.clone(), default: defaults.get(k).cloned().unwrap_or(Value::Null), draws: None })
        })
        .collect();
    Ok((named, objects))
}

/// [ISO/IEC 9075-2:2023 §11.49 SR13, §15.10, §15.13, §15.16] The INSERT,
/// searched UPDATE or searched DELETE `stmt` of a triggered action, bound
/// in `cx` as its owner. If it changes a view that is not updatable and
/// that only INSTEAD OF triggers change, it is bound over the view's rows,
/// as it runs (`instead_of`). It returns whether it is one. Any other is
/// bound through its table, as it runs.
///
/// # Errors
///
/// As the binding of `instead_of` fails.
pub(in crate::db) fn bind_taken(cx: Context<'_>, stmt: &SqlStatement) -> Result<bool> {
    let Some((table, event)) = target(stmt) else { return Ok(false) };
    let name = qualify(table, cx.schema);
    let (Some(view), Some(_)) = (cx.db.catalog.view(&name), instead_for(cx.db, &name, event)) else { return Ok(false) };
    if updatable(cx.db, &name) {
        return Ok(false);
    }
    if let SqlStatement::Insert(i) = stmt {
        let (_, objects) = inserted_objects(cx.db, cx.who(), (view, i), (&view.columns, &[]))?;
        if let InsertSource::Query(q) = &i.source {
            bind_insert_query(cx, q, &objects)?;
        }
    } else if let SqlStatement::UpdateSearched { set, where_clause, .. } = stmt {
        bind_changed(cx, view, (set, where_clause.as_ref()))?;
    } else if let SqlStatement::DeleteSearched { where_clause, .. } = stmt {
        bind_changed(cx, view, (&[], where_clause.as_ref()))?;
    }
    Ok(true)
}

/// The table an INSERT, searched UPDATE or searched DELETE `stmt` changes,
/// and its event. Any other statement has none.
fn target(stmt: &SqlStatement) -> Option<(&TableName, Event)> {
    if let SqlStatement::Insert(i) = stmt {
        Some((&i.table, Event::Insert))
    } else if let SqlStatement::UpdateSearched { table, .. } = stmt {
        Some((table, Event::Update))
    } else if let SqlStatement::DeleteSearched { table, .. } = stmt {
        Some((table, Event::Delete))
    } else {
        None
    }
}

/// An UPDATE of `view` by `set`, or a DELETE if `set` is empty, where
/// `where_clause`, bound in `cx` over the view's rows, none read.
fn bind_changed(cx: Context<'_>, view: &ViewDesc, (set, where_clause): (&[SetClause], Option<&SearchCondition>)) -> Result<()> {
    let set = &super::mutated::unmutated(cx.db, view, set)?;
    let (spec, _) = changed_spec(cx.db, cx.who(), (view, set, where_clause))?;
    let over = cx.params.clone().with_transitions(Arc::new(read_as(view, HeldRows::new(cx.db.list_space()), cx.params)));
    bind_select(Context { params: &over, ..cx }, &spec).map(drop)
}

/// Checks that the cell `user` holds `wanted` on `view`.
fn held(st: &State, user: Who<'_>, view: &ViewDesc, wanted: &Actions) -> Result<()> {
    let (holds, _) = applicable(&*st.catalog, user, &view.name);
    let names: Vec<String> = view.columns.iter().map(|c| c.name.clone()).collect();
    let Some(lacked) = holds.missing(wanted, &names) else { return Ok(()) };
    let msg = format!("[ISO/IEC 9075-2:2023 §14.9 AR1, §14.11 AR1, §14.14 AR1] {} lacks {lacked} on {}", user.auth, view.name);
    Err(SqlError::new(Code::Privilege, msg).about(Subject::table(view.name.parts())))
}

/// The position of column `name` of `view`, which the rule `cited` says
/// a column it names identifies.
fn column_of(view: &ViewDesc, name: &str, cited: &str) -> Result<usize> {
    view.columns.iter().position(|c| c.name == name).ok_or_else(|| rule(format!("[{cited}] view {} has no column {name}", view.name)))
}

/// [ISO/IEC 9075-2:2023 §14.15 SR2, SR3] The columns of `view` `set`
/// assigns, each once.
fn set_columns(view: &ViewDesc, set: &[SetClause]) -> Result<Vec<usize>> {
    let mut columns = Vec::with_capacity(set.len());
    for s in set {
        if s.element.is_some() {
            return Err(SqlError::new(
                Code::Unsupported,
                "[DESIGN] an INSTEAD OF trigger's view takes no element of an array as an update target",
            ));
        }
        let k = column_of(view, &s.column, UPDATE_COLUMN)?;
        if columns.contains(&k) {
            return Err(rule(format!("[ISO/IEC 9075-2:2023 §14.15 SR8] column {} is assigned twice", s.column)));
        }
        columns.push(k);
    }
    Ok(columns)
}

/// `old`, with each of `columns` that `set` assigns given its value. A
/// value expression takes the next of `values`, and DEFAULT its column's
/// of `defaults` [§11.5 GR3d]. Any other takes the null value.
fn replaced(view: &ViewDesc, old: &Row, (set, columns): (&[SetClause], &[usize]), (values, defaults): (&[Value], &[Value])) -> Result<Row> {
    let mut new = old.clone();
    let mut values = values.iter();
    for (s, &k) in set.iter().zip(columns) {
        let v = match &s.value {
            UpdateSource::Value(_) => values.next().cloned().unwrap_or(Value::Null),
            UpdateSource::Default => defaults.get(k).cloned().unwrap_or(Value::Null),
            UpdateSource::Null => Value::Null,
        };
        let (Some(slot), Some(c)) = (new.get_mut(k), view.columns.get(k)) else { continue };
        *slot = assign(v, &c.data_type, STORED)?;
    }
    Ok(new)
}

/// The rows of `view`, as its owner reads them.
pub(in crate::db) fn view_rows(cx: StatementContext<'_>, view: &ViewDesc) -> Result<HeldRows<Row>> {
    let owner = owner_of(&*cx.st.catalog, &view.name.auth).to_owned();
    let named = TableName { auth: Some(view.name.auth.clone()), ident: view.name.ident.clone(), at: 0 };
    let spec = QuerySpecification { distinct: false, select_list: SelectList::Star, table_expression: from(named, None) };
    let params = Params::new();
    let bound = bind_select(Context::new(cx.st, &owner, &params), &spec)?;
    let mut rows = HeldRows::new(cx.st.list_space());
    for read in run(cx, bound.plan)? {
        rows.push(read?)?;
    }
    Ok(rows)
}

/// `rows` of `view`, read as a transition table of its name and columns.
/// For a statement of a triggered action, `params`, they sit beside the
/// action's own transition variables and tables, which its WHERE and SET
/// values may read [ISO/IEC 9075-2:2023 §6.6 SR9, §7.6 SR6].
fn read_as(view: &ViewDesc, rows: HeldRows<Row>, params: &Params) -> Transitions {
    let table = TransitionRows::with(rows);
    let columns: Vec<ColumnDesc> = view.columns.clone();
    let beside = params.transitions_shared();
    Transitions {
        subject: view.name.clone(),
        columns,
        old_row: None,
        new_row: None,
        old_table: Some((view.name.ident.clone(), table)),
        new_table: None,
        horizon: params.horizon().clone(),
        assigns: false,
        beside,
    }
}

/// The rows of `logical`, run in `cx`, the tables it reads locked.
fn run(cx: StatementContext<'_>, logical: LogicalPlan) -> Result<crate::exec::RowIter> {
    let (optimized, _, physical) = plan(cx.st, logical);
    for t in optimized.tables() {
        cx.st.read_lock(cx.tx, &t)?;
    }
    Ok(execute(physical, cx.st, cx.tx.id))
}

/// SELECT `list` FROM `table` WHERE `condition`, with `table` named
/// unqualified.
fn query(table: &str, list: SelectList, condition: Option<SearchCondition>) -> QuerySpecification {
    let named = TableName { auth: None, ident: table.to_owned(), at: 0 };
    QuerySpecification { distinct: false, select_list: list, table_expression: from(named, condition) }
}

/// FROM `table` WHERE `condition`.
fn from(table: TableName, where_clause: Option<SearchCondition>) -> TableExpression {
    let reference = TableReference::Table(NamedTable { table, only: false, correlation: None, columns: None, system_time: None });
    TableExpression { from: vec![reference], where_clause, group_by: None, having: None, window: Vec::new() }
}

/// A select list item of `value`.
fn item(value: ValueExpression) -> SelectSublist {
    SelectSublist::Derived(SelectItem { value, alias: None, at: 0 })
}

/// A reference to column `name`.
fn column(name: &str) -> ValueExpression {
    ValueExpression::Column(ColumnSpecification { qualifier: None, column: name.to_owned(), catalog: None, at: 0 })
}
