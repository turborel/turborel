//! [X3.135-1986 §6.5] Viewed tables, where a query or a data-changing
//! statement names one. Whether a view is materialized is
//! implementor-defined [GR1]. Here it is not. Its `<query expression>`
//! [ISO/IEC 9075:1992 §11.19] is bound where it is named, with the view's
//! `<authorization identifier>` [X3.135-1986 §5.4 SR2, §6.6 SR3a i], into
//! the plan of the query naming it, so the optimizer sees through it.
//!
//! An updatable view [SR3] is read as the base table its rows are derived
//! from [GR2]. Its columns are columns of that table's rows, and the
//! conditions of the views between are a filter on them. So a cursor over
//! it, an index on the base table, and INSERT, UPDATE and DELETE through it
//! work as on the table itself. Any other view is its bound plan.

use super::query::Nesting;
use super::set_operations::bind_query_expression;
use super::statements::updatable_query;
use super::unnest::Unnested;
use super::{Bound, Context, OutColumn, Purpose, Uses, qualify, rule};
use crate::ast::{QueryExpression, QuerySpecification, SelectItem, SelectList, SelectSublist, TableReference, ValueExpression};
use crate::catalog::{CheckLevels, ColumnDesc, Principal, QualifiedName, TableDesc, ViewDesc, owner_of};
use crate::db::State;
use crate::error::{Code, Result, SqlError, Subject};
use crate::logical::{Cond, Expr, LogicalPlan, and_all};
use crate::params::Params;
use crate::parser::Parser;
use crate::settings::{self, Own};
use crate::system::{self, DEFINITION_SCHEMA, INFORMATION_SCHEMA, SystemTable, SystemView, desc_of};
use crate::value::datetime::Clocked;

use std::cell::Cell;
use std::sync::Arc;

/// An updatable view, read as its base table.
#[derive(Clone)]
pub(super) struct ViewBase {
    /// The base table.
    pub(super) base: TableDesc,
    /// The base table column each column of the view is.
    pub(super) map: Vec<usize>,
    /// The view's own `<where clause>`, over the base table's rows.
    pub(super) own: Option<Cond>,
    /// Its own and those of the views between, over the base table's rows.
    pub(super) cond: Option<Cond>,
    /// Those of the views between alone, of the table its query reads.
    pub(super) below: Option<Cond>,
}

/// Where the rows of a FROM item come from.
#[derive(Clone)]
pub(super) enum Source {
    /// A base table.
    Table,
    /// An updatable view, read as its base table.
    Base(Box<ViewBase>),
    /// Another view, or a derived table, as its bound plan.
    Derived(LogicalPlan),
    /// The common columns of a NATURAL or USING join (`binder/from.rs`).
    Common,
    /// A system table, of INFORMATION_SCHEMA or DEFINITION_SCHEMA, its rows made as it is read
    /// (`system.rs`).
    System(Arc<dyn SystemTable>),
    /// [ISO/IEC 9075-2:2023 §7.6 SR8] A collection derived table
    /// (`binder/unnest.rs`).
    Unnest(Box<Unnested>),
    /// [ISO/IEC 9075-2:2023 §7.6 SR15a] A range variable of a `<table
    /// argument>` of a `<PTF derived table>`, whose rows the plan of the
    /// first item of its group gives (`binder/ptf.rs`).
    Argument,
}

/// A table or view by name. It holds its description (a view's columns,
/// with no UNIQUE constraint or engine), and where its rows come from.
pub(super) struct Named {
    pub(super) desc: TableDesc,
    pub(super) source: Source,
}

/// An internal error. A bound view is not the shape binding gives.
fn broken(what: &str) -> SqlError {
    SqlError::new(Code::Api, format!("[DESIGN] {what}"))
}

/// Who reads a table or view. It says what for, with the settings of its
/// session, as which current user, which a view's CURRENT_USER is [ISO/IEC
/// 9075:1992 §4.26, §6.2 GR9], and whether it may read the Definition
/// Schema (`Context::definitions`).
#[derive(Clone, Copy)]
pub(super) struct Reader<'a> {
    pub(super) purpose: Purpose,
    pub(super) own: &'a Own,
    pub(super) user: Principal<'a>,
    pub(super) definitions: bool,
    pub(super) now: Clocked<'a>,
    /// The views and routine bodies the query is bound within.
    pub(super) expanded: u8,
}

impl<'a> Reader<'a> {
    /// The reader of a query bound with `cx`.
    pub(super) fn of(cx: &Context<'a>) -> Reader<'a> {
        Reader {
            purpose: cx.purpose.of_view(),
            own: cx.own,
            user: cx.user,
            definitions: cx.definitions,
            now: cx.now,
            expanded: cx.expanded,
        }
    }
}

/// [OGC 06-104r4 §7.1, Annex C.3.3.3 T1] The view of Simple feature
/// access an unqualified `table` names where nothing of the default
/// schema `schema` is of its name, GEOMETRY_COLUMNS say, and that name as
/// its correlation name, by which a column of it is qualified (RULES.md
/// D136).
pub(super) fn public_view(db: &State, table: &crate::ast::TableName, schema: &str) -> Option<(QualifiedName, Option<String>)> {
    if table.auth.is_some() {
        return None;
    }
    let public = system::sf_public(&table.ident)?;
    let own = qualify(table, schema);
    let system_defined = db.system.contains_key(&own) || system::view(&own).is_some();
    if system_defined || db.catalog.table(&own).is_some() || db.catalog.view(&own).is_some() {
        return None;
    }
    Some((public, Some(table.ident.clone())))
}

/// The table or view `name` [X3.135-1986 §5.4 SR5], system table, or view
/// of the Information Schema, as `reader` reads it.
pub(super) fn named(db: &State, name: &QualifiedName, reader: Reader<'_>) -> Result<Named> {
    if let Some(table) = db.system.get(name) {
        if (name.auth == DEFINITION_SCHEMA || name.auth == system::ST_DEFINITION_SCHEMA) && !reader.definitions {
            return Err(rule(format!("[ISO/IEC 9075:1992 §21.1] the Definition Schema cannot be accessed in an SQL-statement: {name}")));
        }
        return Ok(Named { desc: desc_of(&**table), source: Source::System(Arc::clone(table)) });
    }
    if let Some(view) = system::view(name) {
        let bound = bind_system_view(db, view, reader)?;
        let desc = TableDesc { columns: described(&bound.columns), ..unconstrained(name) };
        return Ok(Named { desc, source: Source::Derived(bound.plan) });
    }
    // [§21.1] The database's own tables there, of kept totals, as the
    // Definition Schema's, no statement names.
    if name.auth == DEFINITION_SCHEMA {
        return Err(rule(format!("[ISO/IEC 9075:1992 §21.1] the Definition Schema cannot be accessed in an SQL-statement: {name}")));
    }
    if let Some(desc) = db.catalog.table(name) {
        return Ok(Named { desc: desc.clone(), source: Source::Table });
    }
    let undefined = || rule(format!("[X3.135-1986 §5.4 SR5] table {name} is not defined")).about(Subject::table(name.parts()));
    let view = db.catalog.view(name).ok_or_else(undefined)?;
    let desc = TableDesc { columns: view.columns.clone(), typed: view.typed.clone(), ..unconstrained(name) };
    Ok(Named { desc, source: expand(db, view, reader)? })
}

/// [ISO/IEC 9075-2:2023 §11.3 SR9b iii] The descriptor of the table or
/// view `name`, system table, or view of the Information Schema, whose
/// columns a `<like clause>` copies, as `user` reads it. Of a view, it has
/// its columns alone.
///
/// # Errors
///
/// As a `<table reference>` that names it.
pub fn table_columns(db: &State, name: &QualifiedName, user: Principal<'_>) -> Result<TableDesc> {
    let reader = Reader {
        purpose: Purpose::Query,
        own: &settings::NONE,
        user,
        definitions: false,
        now: Clocked::new(db.now(&settings::NONE), None),
        expanded: 0,
    };
    Ok(named(db, name, reader)?.desc)
}

/// The description of a view `name`, its columns yet to be given. It has
/// no constraint or engine.
pub(super) fn unconstrained(name: &QualifiedName) -> TableDesc {
    TableDesc {
        periods: Vec::new(),
        typed: None,
        name: name.clone(),
        columns: Vec::new(),
        constraints: Vec::new(),
        engine: String::new(),
        options: Vec::new(),
        generation: 0,
        temporary: None,
        span: 0,
    }
}

/// The columns of a view whose query's result has `columns`.
pub(super) fn described(columns: &[OutColumn]) -> Vec<ColumnDesc> {
    let column = |c: &OutColumn| ColumnDesc {
        name: c.name.clone().unwrap_or_default(),
        data_type: c.data_type.clone(),
        not_null: c.not_null,
        default: None,
        domain: None,
        collation: c.collation.clone(),
        generated: None,
    };
    columns.iter().map(column).collect()
}

/// [ISO/IEC 9075:1992 §21.2] The query of the Information Schema's `view`,
/// bound as INFORMATION_SCHEMA's, which owns it, reading the Definition
/// Schema, for `reader`, whose CURRENT_USER it shows what of.
fn bind_system_view(db: &State, view: &SystemView, Reader { purpose, own, user, now, .. }: Reader<'_>) -> Result<Bound> {
    let query = Parser::new(view.query)?.view_query()?;
    let params = Params::new();
    let cx = Context { purpose, own, user, now, definitions: true, ..Context::new(db, INFORMATION_SCHEMA, &params) };
    bind_query_expression(cx, &query, &Nesting::Query)
}

/// [ISO/IEC 9075:1992 §21.3.10] The columns of the Information Schema's
/// `view`.
///
/// # Errors
///
/// Its query does not bind. That is a defect.
pub(crate) fn system_view_columns(db: &State, view: &SystemView) -> Result<Vec<ColumnDesc>> {
    let reader = Reader {
        purpose: Purpose::Query,
        own: &settings::NONE,
        user: Principal::sole(db.catalog.roles(), INFORMATION_SCHEMA),
        definitions: true,
        now: db.now(&settings::NONE).into(),
        expanded: 0,
    };
    Ok(described(&bind_system_view(db, view, reader)?.columns))
}

/// [ISO/IEC 9075:1992 §21.3.12] The columns of tables and views `view`'s
/// query references, explicitly or by `*`, once each, as its owner binds it.
///
/// # Errors
///
/// Its query does not bind.
pub(crate) fn view_uses(db: &State, view: &ViewDesc) -> Result<Vec<(QualifiedName, String)>> {
    let query = Parser::for_stored(&view.query)?.view_query()?;
    let (params, uses) = (Params::new(), Uses::default());
    let cx = Context {
        horizon: &view.horizon,
        uses: Some(&uses),
        schema: &view.names,
        ..Context::new(db, owner_of(&*db.catalog, &view.name.auth), &params)
    };
    bind_query_expression(cx, &query, &Nesting::Query)?;
    Ok(once_each(uses.into_inner()))
}

/// `uses`, each once, in the order first referenced.
pub(crate) fn once_each(uses: Vec<(QualifiedName, String)>) -> Vec<(QualifiedName, String)> {
    let mut seen = Vec::with_capacity(uses.len());
    for u in uses {
        if !seen.contains(&u) {
            seen.push(u);
        }
    }
    seen
}

/// The name column `i` of the named table or view `name` has there, if
/// it is a base table, view or system table.
pub(super) fn column_name(db: &State, name: &QualifiedName, i: usize) -> Option<String> {
    let columns = match (db.catalog.table(name), db.catalog.view(name), db.system.get(name)) {
        (Some(table), _, _) => table.columns.clone(),
        (None, Some(view), _) => view.columns.clone(),
        (None, None, Some(table)) => table.columns(),
        (None, None, None) => system::view(name).and_then(|v| system_view_columns(db, v).ok())?,
    };
    columns.into_iter().nth(i).map(|c| c.name)
}

/// The degree of `view`'s query bound now, as its owner's. It is for a
/// change of a table it reads, which a view that refers to what changed no
/// longer binds to, or not to as many columns (`db/alter.rs`). Of a
/// referenceable view, it counts the self-referencing column it adds, if it
/// adds one.
///
/// # Errors
///
/// The query does not bind.
pub fn view_degree(db: &State, view: &ViewDesc) -> Result<usize> {
    let query = Parser::for_stored(&view.query)?.view_query()?;
    let params = Params::new();
    let cx = Context { horizon: &view.horizon, schema: &view.names, ..Context::new(db, owner_of(&*db.catalog, &view.name.auth), &params) };
    let degree = bind_query_expression(cx, &query, &Nesting::Query)?.columns.len();
    Ok(degree.saturating_add(super::referenceable::beyond_query(view)))
}

/// [X3.135-1986 §6.5 GR1] The rows of `view`. They are its query, bound as
/// its owner's for `purpose`, and for an updatable view read as its base
/// table. Of a referenceable view, they are its own rows
/// (`binder/referenceable.rs`).
fn expand(db: &State, view: &ViewDesc, reader: Reader<'_>) -> Result<Source> {
    if view.typed.is_some() {
        return Ok(Source::Derived(super::referenceable::own_rows(db, view, reader)?));
    }
    let Reader { purpose, own, user, now, expanded, .. } = reader;
    let query = Parser::for_stored(&view.query)?.view_query()?;
    let params = Params::new();
    let cx = Context {
        purpose,
        horizon: &view.horizon,
        own,
        user,
        now,
        expanded: super::context::deeper(expanded)?,
        schema: &view.names,
        ..Context::new(db, owner_of(&*db.catalog, &view.name.auth), &params)
    };
    // An updatable view's rows are its query specification's. Its ORDER
    // BY orders none of a query that names it [ISO/IEC 9075-2:2023 §7.17
    // GR5].
    let rows = if view.updates.is_some() { query.updatable_body().unwrap_or(&query) } else { &query };
    let bound = bind_query_expression(cx, rows, &Nesting::Query)?;
    if view.updates.is_none() {
        return Ok(Source::Derived(bound.plan));
    }
    let has_where = query.updatable_spec().is_some_and(|spec| spec.table_expression.where_clause.is_some());
    let base = collapse(db, bound.plan, has_where)?;
    Ok(Source::Base(Box::new(base)))
}

/// The bound plan of an updatable view, which is its select list of
/// columns [X3.135-1986 §5.25 SR11b] over its own WHERE condition, if
/// `has_where`, over those of the views between, over a scan of the base
/// table. It is given as a `ViewBase`.
fn collapse(db: &State, plan: LogicalPlan, has_where: bool) -> Result<ViewBase> {
    let LogicalPlan::Project { exprs, input } = plan else { return Err(broken("an updatable view is not a projection")) };
    let map = exprs
        .iter()
        .map(|e| if let Expr::Column(c) = e { Ok(*c) } else { Err(broken("an updatable view has a column that is not one")) })
        .collect::<Result<Vec<_>>>()?;
    let mut conds = Vec::new();
    let mut node = *input;
    let table = loop {
        match node {
            LogicalPlan::Filter { cond, input: below } => {
                conds.push(cond);
                node = *below;
            }
            LogicalPlan::Scan { table, .. } => break table,
            other @ (LogicalPlan::Product { .. }
            | LogicalPlan::OuterJoin { .. }
            | LogicalPlan::SemiJoin { .. }
            | LogicalPlan::MarkJoin(_)
            | LogicalPlan::Aggregate { .. }
            | LogicalPlan::Project { .. }
            | LogicalPlan::Distinct { .. }
            | LogicalPlan::SetOp { .. }
            | LogicalPlan::Values { .. }
            | LogicalPlan::System { .. }
            | LogicalPlan::Sort { .. }
            | LogicalPlan::Limit { .. }
            | LogicalPlan::Recursive { .. }
            | LogicalPlan::Unnest(..)
            | LogicalPlan::Window(..)
            | LogicalPlan::Recognize(..)
            | LogicalPlan::Polymorphic(..)
            | LogicalPlan::WorkTable { .. }
            | LogicalPlan::Transition { .. }) => return Err(broken(&format!("an updatable view reads {}", other.explain()))),
        }
    };
    let base = db.catalog.table(&table).cloned().ok_or_else(|| broken(&format!("an updatable view reads {table}, not a table")))?;
    let own = conds.first().filter(|_| has_where).cloned();
    let below = and_all(conds.iter().skip(usize::from(has_where)).cloned().collect());
    Ok(ViewBase { base, map, own, cond: and_all(conds), below })
}

/// [X3.135-1986 §6.5 GR2] The table a data-changing statement that names a
/// table or view changes.
pub struct WriteTarget {
    /// The table or view named, as privileges and column names refer to it.
    pub named: TableDesc,
    /// The base table whose rows change.
    pub base: TableDesc,
    /// The base table column each column of `named` is.
    pub map: Vec<usize>,
    /// [ISO/IEC 9075:1992 §11.19 GR11] The views WITH CHECK OPTION it
    /// spans, which every row it inserts or updates is checked against.
    pub checks: Vec<ViewCheck>,
    /// The conditions of the views between, which the rows it changes meet.
    pub(super) cond: Option<Cond>,
    /// Where the rows of `named` come from.
    pub(super) source: Source,
}

/// The table a statement that changes the table or view `name` changes.
/// It is the table, or the base table of an updatable view.
///
/// # Errors
///
/// `name` is not defined [X3.135-1986 §5.4 SR5], or is a read-only table,
/// which the rule `read_only` (e.g. "X3.135-1986 §8.7 SR2") forbids. A
/// view's instant read is noted in `noted`, if given (`Clocked`).
pub fn write_target(
    db: &State,
    name: &QualifiedName,
    (read_only, user): (&str, Principal<'_>),
    noted: Option<&Cell<bool>>,
) -> Result<WriteTarget> {
    let only_select =
        [INFORMATION_SCHEMA, DEFINITION_SCHEMA, system::ST_INFORMTN_SCHEMA, system::ST_DEFINITION_SCHEMA, system::SF_INFORMTN_SCHEMA];
    if only_select.contains(&name.auth.as_str()) {
        return Err(SqlError::new(
            Code::Privilege,
            format!("[ISO/IEC 9075:1992 §21.1] only SELECT is granted on {name}, so it cannot be updated"),
        )
        .about(Subject::table(name.parts())));
    }
    super::referenceable::writable(db, name)?;
    let Named { desc, source, .. } = named(
        db,
        name,
        Reader {
            purpose: Purpose::Query,
            own: &settings::NONE,
            user,
            definitions: false,
            now: Clocked::new(db.now(&settings::NONE), noted),
            expanded: 0,
        },
    )?;
    match &source {
        Source::Table => {
            let map = (0..desc.columns.len()).collect();
            Ok(WriteTarget { named: desc.clone(), base: desc, map, checks: Vec::new(), cond: None, source })
        }
        Source::Base(vb) => {
            let checks = spanned(db, name, (vb, user), noted)?;
            let (base, map, cond) = (vb.base.clone(), vb.map.clone(), vb.cond.clone());
            Ok(WriteTarget { named: desc, base, map, checks, cond, source })
        }
        Source::Derived(_) | Source::Common | Source::Unnest(_) | Source::Argument => {
            Err(rule(format!("[{read_only}; X3.135-1986 §4.4] {name} is a read-only table")))
        }
        Source::System(_) => Err(SqlError::new(
            Code::Privilege,
            format!("[ISO/IEC 9075:1992 §21.1] only SELECT is granted on {name}, so it cannot be updated"),
        )
        .about(Subject::table(name.parts()))),
    }
}

/// [ISO/IEC 9075-2:2023 §14.12 SR2 to SR4] The view `name` as the target
/// of a MERGE whose every WHEN clause its INSTEAD OF triggers take, read
/// as `user` reads it. It has its own columns, no table under it written
/// and no view checked. A view's instant read is noted in `noted`, if given.
///
/// # Errors
///
/// `name` is not defined, or a view it reads breaks a rule.
pub(super) fn trigger_target(db: &State, name: &QualifiedName, user: Principal<'_>, noted: Option<&Cell<bool>>) -> Result<WriteTarget> {
    let reader = Reader {
        purpose: Purpose::Query,
        own: &settings::NONE,
        user,
        definitions: false,
        now: Clocked::new(db.now(&settings::NONE), noted),
        expanded: 0,
    };
    let Named { mut desc, source, .. } = named(db, name, reader)?;
    // [ISO/IEC 9075-2:2023 §11.5 GR3d] SET C = DEFAULT gives C its
    // counterpart's default.
    desc.columns = super::counterparts::defaulted(db, std::mem::take(&mut desc.columns), &source);
    let map = (0..desc.columns.len()).collect();
    Ok(WriteTarget { named: desc.clone(), base: desc, map, checks: Vec::new(), cond: None, source })
}

/// [ISO/IEC 9075:1992 §11.19 GR11] A view WITH CHECK OPTION that an
/// update operation spans, and what of it a row of the base table is
/// checked against, at the end of the statement \[GR12\].
#[derive(Debug, Clone)]
pub struct ViewCheck {
    /// The view.
    pub view: QualifiedName,
    /// Its `<levels clause>`.
    pub levels: CheckLevels,
    /// Its own `<where clause>`, over the base table's rows.
    pub own: Option<Cond>,
    /// Those of the views under it. They say whether a row appears in the
    /// table its query reads.
    pub below: Option<Cond>,
}

/// [ISO/IEC 9075:1992 §11.19 GR9, GR11] The views WITH CHECK OPTION the
/// updatable view `name`, read as `vb`, spans. They are itself, and each
/// view under it, down to the base table, read as `user` reads it.
fn spanned(db: &State, name: &QualifiedName, (vb, user): (&ViewBase, Principal<'_>), noted: Option<&Cell<bool>>) -> Result<Vec<ViewCheck>> {
    let now = Clocked::new(db.now(&settings::NONE), noted);
    let reader = Reader { purpose: Purpose::Query, own: &settings::NONE, user, definitions: false, now, expanded: 0 };
    let mut checks = Vec::new();
    let (mut at, mut read) = (name.clone(), vb.clone());
    while let Some(view) = db.catalog.view(&at) {
        if let Some(levels) = view.check_option {
            checks.push(ViewCheck { view: at.clone(), levels, own: read.own.clone(), below: read.below.clone() });
        }
        let Some((under, _)) = &view.updates else { break };
        let Named { source: Source::Base(next), .. } = named(db, under, reader)? else { break };
        (at, read) = (under.clone(), *next);
    }
    Ok(checks)
}

/// [X3.135-1986 §6.5; ISO/IEC 9075:1992 §11.19] The `<query expression>`
/// of a view, bound, and what the catalog keeps of it.
pub struct BoundView {
    /// The bound query.
    pub bound: Bound,
    /// Whether it makes a grouped view [X3.135-1986 §6.5 SR8; ISO/IEC
    /// 9075:1992 §11.19 SR7].
    pub grouped: bool,
    /// For an updatable view [X3.135-1986 §6.5 SR3], the table its `<from
    /// clause>` names, and the column of that table each of its columns is
    /// [X3.135-1986 §6.5 GR2].
    pub updates: Option<(QualifiedName, Vec<usize>)>,
    /// The tables it names, in subqueries too.
    pub reads: Vec<QualifiedName>,
}

/// [X3.135-1986 §6.5; ISO/IEC 9075:1992 §11.19] Binds the `<query
/// expression>` of a view of the schema `cx.auth`.
///
/// # Errors
///
/// It breaks a rule of its query.
pub fn bind_view(cx: Context<'_>, query: &QueryExpression) -> Result<BoundView> {
    let bound = bind_query_expression(cx, query, &Nesting::Query)?;
    let grouped =
        query.unordered().spec().is_some_and(|spec| spec.table_expression.group_by.is_some() || spec.table_expression.having.is_some());
    let mut reads = Vec::new();
    named_tables(cx, query, &mut reads);
    // [ISO/IEC 9075:1992 §11.19 SR6, §7.10 SR4] updatable only if it is
    // an updatable <query specification>, of no OFFSET or FETCH FIRST
    // [ISO/IEC 9075-2:2023 §7.17 SR7].
    let updates = match query.updatable_spec() {
        Some(spec) => updates(cx, spec, &bound.plan.subquery_tables())?,
        None => None,
    };
    Ok(BoundView { bound, grouped, updates, reads })
}

/// [X3.135-1986 §6.5 SR3, §5.25 SR11; ISO/IEC 9075:1992 §7.9 SR12] For an
/// updatable query specification, whose one table is updatable, and whose
/// leaf generally underlying table its subqueries, which read `reads`, do
/// not read \[SR12d\]. It gives that table, and the column of it each select
/// list item is.
fn updates(cx: Context<'_>, spec: &QuerySpecification, reads: &[QualifiedName]) -> Result<Option<(QualifiedName, Vec<usize>)>> {
    let Some(r) = spec.table_expression.from.first().filter(|_| updatable_query(spec)).and_then(TableReference::named) else {
        return Ok(None);
    };
    let name = resolved(cx.db, &r.table, cx.schema);
    let Named { desc, source, .. } = named(cx.db, &name, Reader { purpose: Purpose::Query, ..Reader::of(&cx) })?;
    let leaf = match &source {
        Source::Table => &name,
        Source::Base(vb) => &vb.base.name,
        Source::Derived(_) | Source::Common | Source::System(_) | Source::Unnest(_) | Source::Argument => return Ok(None),
    };
    if reads.contains(leaf) {
        return Ok(None);
    }
    // [EXTENSION] (§4.2) Of `*`, every column but a node or edge table's
    // hidden pseudo-columns.
    let all = || desc.columns.iter().enumerate().filter(|(_, c)| !c.hidden()).map(|(k, _)| k).collect::<Vec<_>>();
    let map = match &spec.select_list {
        SelectList::Star => Some(all()),
        SelectList::Values(vs) => vs
            .iter()
            .map(|v| match v {
                SelectSublist::Derived(SelectItem { value: ValueExpression::Column(cs), .. }) => desc.column(&cs.column).map(|c| vec![c]),
                // [ISO/IEC 9075-2:2023 §7.16 SR23, SR25c] a value that is
                // not a column, a field of a row among them, has no
                // counterpart in the leaf, so the view is not updatable.
                SelectSublist::Derived(_) | SelectSublist::Fields { .. } => None,
                SelectSublist::All(_) => Some(all()),
            })
            .collect::<Option<Vec<_>>>()
            .map(|m| m.concat()),
    };
    Ok(map.map(|m| (name, m)))
}

/// Adds to `out` the tables the `<from clause>`s of `query` and of its
/// subqueries name, a view of Simple feature access too (`public_view`).
fn named_tables(cx: Context<'_>, query: &QueryExpression, out: &mut Vec<QualifiedName>) {
    let mut names = Vec::new();
    query.table_names(&mut names);
    out.extend(names.into_iter().map(|t| resolved(cx.db, t, cx.schema)));
}

/// The table or view `table` names, of the default schema `schema` if
/// unqualified, or the view of Simple feature access (`public_view`).
pub(super) fn resolved(db: &State, table: &crate::ast::TableName, schema: &str) -> QualifiedName {
    public_view(db, table, schema).map_or_else(|| qualify(table, schema), |(name, _)| name)
}
