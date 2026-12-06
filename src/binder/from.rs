//! [X3.135-1986 §5.20; ISO/IEC 9075:1992 §6.3, §7.4, §7.5] The `<from
//! clause>`, bound. Its table references, each a table or view, a derived
//! table or a joined table, are laid out one after another in the FROM row.
//!
//! Each table and derived table is a `FromItem`, at its place in the row.
//! A joined table is a `Tree` over the items of its operands, whose row is
//! theirs side by side [§7.5 SR5]. For NATURAL or USING, the columns
//! COALESCE gives the corresponding join columns [SR6d] follow them, an
//! item of their own that no `<qualifier>` names. The columns a query sees
//! unqualified, and * gives, are those of the table references' results
//! (`From::visible_of`). So a NATURAL join's result has its common columns
//! once [SR6f], not each operand's. Every correlation and table name of
//! the FROM clause, inside a joined table too, is exposed to the query
//! [§6.3 SR2a].
//!
//! An inner or cross join is planned as the filter over the product its
//! rows are [§7.5 GR1b, GR1c], which the optimizer plans as any. An outer
//! join is planned as `LogicalPlan::OuterJoin`.

use std::collections::BTreeSet;
use std::sync::Arc;

use super::natural::natural;
use super::partitioned::Partitioned;
use super::query::Nesting;
use super::set_operations::bind_query_expression;
use super::subquery::Outer;
use super::unnest::{Placed, not_lateral, placed, unnest_item};
use super::views::{Named, Reader, Source, ViewBase, named};
use super::{Binder, Context, OutColumn, Purpose, Scope, qualify, require, rule, with};
use crate::ast::{DerivedTable, JoinKind, JoinSpecification, JoinedTable, NamedTable, SearchCondition, TableReference};
use crate::catalog::{Actions, ColumnDesc, Horizon, QualifiedName, TableDesc, Underlying};
use crate::error::{At, Code, Result, SqlError};
use crate::logical::{Cond, Expr, LogicalPlan, cond_columns};
use crate::system::SystemRead;

/// A table, view or derived table of a `<from clause>`, or the common
/// columns of a NATURAL or USING join, at its place in the FROM row.
#[derive(Clone)]
pub(super) struct FromItem {
    /// The table or view named, or the correlation name, of no schema.
    pub(super) table: QualifiedName,
    /// Where its `<table reference>` is written.
    pub(super) at: usize,
    pub(super) correlation: Option<String>,
    /// Its description, as a view's or derived table's columns.
    pub(super) desc: TableDesc,
    /// [X3.135-1986 §5.20 GR2b] The position of this table's first column
    /// in the product row.
    pub(super) offset: usize,
    /// Where its rows come from.
    pub(super) source: Source,
    /// [ISO/IEC 9075:1992 §7.5 SR7, SR8] Whether an outer join may give it
    /// nulls, a column NOT NULL among them.
    pub(super) nullable: bool,
    /// Its columns that are common columns of a NATURAL or USING join it
    /// is in, which its `<qualifier>` does not reference [ISO/IEC
    /// 9075:1992 §6.4 SR2b, §7.9 SR4].
    pub(super) common: Vec<usize>,
    /// Of a query a `<with clause>` names, what each of its columns is
    /// drawn from, if that is being found (`binder/underlying.rs`). A
    /// column referenced of it is drawn from that [ISO/IEC 9075-2:2023
    /// §7.17 SR23b].
    pub(super) drawn: Option<Box<Underlying>>,
    /// [ISO/IEC 9075-2:2023 §7.6 GR2c] Of a typed table named without
    /// ONLY, its proper subtables, whose rows' superrows are its rows too.
    pub(super) family: Vec<QualifiedName>,
}

impl FromItem {
    /// The table or view `table`, written at `at`, with no correlation
    /// name, alone at the start of the row. It is of `desc`, with its rows
    /// from `source`.
    pub(super) fn alone(table: QualifiedName, at: usize, (desc, source): (TableDesc, Source)) -> FromItem {
        FromItem {
            table,
            at,
            correlation: None,
            desc,
            offset: 0,
            source,
            nullable: false,
            common: Vec::new(),
            drawn: None,
            family: Vec::new(),
        }
    }

    pub(super) fn designator(&self) -> &str {
        self.correlation.as_deref().unwrap_or(&self.table.ident)
    }

    /// The number of columns it puts in the product row, of an updatable
    /// view its base table's.
    pub(super) fn width(&self) -> usize {
        match &self.source {
            Source::Base(vb) => vb.base.columns.len(),
            Source::Table | Source::Derived(_) | Source::Common | Source::System(_) | Source::Unnest(_) | Source::Argument => {
                self.desc.columns.len()
            }
        }
    }

    /// The position of its column `i` among the columns it puts in the
    /// product row.
    pub(super) fn position(&self, i: usize) -> usize {
        match &self.source {
            Source::Base(vb) => vb.map.get(i).copied().unwrap_or(i),
            Source::Table | Source::Derived(_) | Source::Common | Source::System(_) | Source::Unnest(_) | Source::Argument => i,
        }
    }

    /// The display names of the columns it puts in the product row. Of an
    /// updatable view they are its names, and the base table's for its
    /// other columns.
    pub(super) fn row_names(&self) -> Vec<String> {
        let designator = if matches!(self.source, Source::Common) { "" } else { self.designator() };
        let named = |i: usize| {
            self.desc.columns.get(i).map(|c| if designator.is_empty() { c.name.clone() } else { format!("{designator}.{}", c.name) })
        };
        match &self.source {
            Source::Base(vb) => (0..)
                .zip(&vb.base.columns)
                .map(|(b, c)| {
                    vb.map.iter().position(|&m| m == b).and_then(named).unwrap_or_else(|| format!("{}.{}", vb.base.name.ident, c.name))
                })
                .collect(),
            Source::Table | Source::Derived(_) | Source::Common | Source::System(_) | Source::Unnest(_) | Source::Argument => {
                (0..self.desc.columns.len()).filter_map(named).collect()
            }
        }
    }

    /// Whether the `<qualifier>` `q` designates this table. A `<correlation
    /// name>` hides the `<table name>`, as only a table reference without
    /// one exposes it [X3.135-1986 §5.20 SR1].
    pub(super) fn designated_by(&self, q: &crate::ast::TableName, auth: &str) -> bool {
        match &self.correlation {
            Some(c) => q.auth.is_none() && q.ident == *c,
            None => qualify(q, auth) == self.table,
        }
    }
}

/// A bound `<table reference>`, an item or a joined table.
pub(super) enum Tree {
    /// The rows of the item at this index.
    Item(usize),
    /// A joined table.
    Join(Box<Join>),
    /// [ISO/IEC 9075-2:2023 §7.6 SR15a] The range variables of a `<PTF
    /// derived table>`, the items at these indexes, in order. Its rows are
    /// those of the first, whose plan gives the columns of them all.
    Group(Vec<usize>),
}

/// [ISO/IEC 9075:1992 §7.5] A joined table, bound.
pub(super) struct Join {
    /// Its `<join type>`.
    pub(super) kind: JoinKind,
    /// Its first operand.
    pub(super) left: Tree,
    /// Its second operand.
    pub(super) right: Tree,
    /// Its condition, over its operands' columns side by side; none if
    /// every pair of rows is a row of it.
    pub(super) cond: Option<Cond>,
    /// For NATURAL or USING, the item of its common columns, and the
    /// expression of each over its operands' columns [SR6d].
    pub(super) common: Option<(usize, Vec<Expr>)>,
    /// [ISO/IEC 9075-2:2023 §7.10] The join partitioning columns of each
    /// operand, the first's then the second's, if it is partitioned.
    pub(super) partitioned: [Option<Partitioned>; 2],
}

/// A bound `<from clause>`, with its items, its table references, and the
/// columns of the FROM row its join conditions use.
pub(super) struct From {
    pub(super) items: Vec<FromItem>,
    pub(super) trees: Vec<Tree>,
    pub(super) used: BTreeSet<usize>,
    /// As a joined table's second operand is bound, the columns the
    /// results of the first operands of the joined tables it is in give,
    /// which a collection derived table in it sees unqualified too
    /// [ISO/IEC 9075-2:2023 §7.6 SR20a].
    pub(super) lateral: Vec<(usize, usize)>,
}

impl From {
    /// The columns a query over `trees` of `items` sees unqualified, and *
    /// gives, in order, each as an item and a column of it.
    pub(super) fn visible_of(trees: &[Tree], items: &[FromItem]) -> Vec<(usize, usize)> {
        trees.iter().flat_map(|t| columns(t, items)).collect()
    }
}

/// The columns of the result of `tree`, in order [§7.5 SR5, SR6f]. Of a
/// NATURAL or USING join they are its common columns, then each operand's
/// others.
pub(super) fn columns(tree: &Tree, items: &[FromItem]) -> Vec<(usize, usize)> {
    match tree {
        Tree::Item(i) => (0..items.get(*i).map_or(0, |it| it.desc.columns.len())).map(|c| (*i, c)).collect(),
        Tree::Group(ids) => ids.iter().flat_map(|&i| columns(&Tree::Item(i), items)).collect(),
        Tree::Join(j) => {
            let (left, right) = (columns(&j.left, items), columns(&j.right, items));
            let Some((common, _)) = &j.common else { return [left, right].concat() };
            let names: Vec<&str> =
                items.get(*common).map(|it| it.desc.columns.iter().map(|c| c.name.as_str()).collect()).unwrap_or_default();
            let other = |&(i, c): &(usize, usize)| !names.contains(&column_name(items, i, c));
            columns(&Tree::Item(*common), items)
                .into_iter()
                .chain(left.into_iter().filter(other))
                .chain(right.into_iter().filter(other))
                .collect()
        }
    }
}

/// The name of column `c` of item `i`.
pub(super) fn column_name(items: &[FromItem], i: usize, c: usize) -> &str {
    items.get(i).and_then(|it| it.desc.columns.get(c)).map_or("", |col| col.name.as_str())
}

/// The items of `tree`, its common columns' among them.
pub(super) fn tree_items(tree: &Tree, out: &mut Vec<usize>) {
    match tree {
        Tree::Item(i) => out.push(*i),
        Tree::Group(ids) => out.extend(ids.iter().copied()),
        Tree::Join(j) => {
            tree_items(&j.left, out);
            tree_items(&j.right, out);
            out.extend(j.common.as_ref().map(|(i, _)| *i));
        }
    }
}

/// The number of columns `tree` puts in the FROM row.
fn width(tree: &Tree, items: &[FromItem]) -> usize {
    let mut ids = Vec::new();
    tree_items(tree, &mut ids);
    ids.iter().filter_map(|&i| items.get(i)).map(FromItem::width).sum()
}

/// What a `<from clause>` is bound in. It is the statement's context, the
/// rule its SELECT privileges cite, and the query a subquery's references
/// go out to.
#[derive(Clone, Copy)]
pub(super) struct Bounds<'a> {
    pub(super) cx: Context<'a>,
    pub(super) clause: &'a str,
    pub(super) outer: Option<&'a Outer<'a>>,
}

/// [X3.135-1986 §5.20; ISO/IEC 9075:1992 §7.4] The table references of a
/// `<from clause>`, bound one after another in the FROM row, no two
/// exposing the same name [§6.3 SR3, SR4].
pub(super) fn bind_from(b: Bounds<'_>, refs: &[TableReference]) -> Result<From> {
    let mut from = From { items: Vec::new(), trees: Vec::new(), used: BTreeSet::new(), lateral: Vec::new() };
    let mut start = 0_usize;
    for r in refs {
        let tree = bind_reference(b, r, start, &mut from)?;
        start = start.saturating_add(width(&tree, &from.items));
        from.trees.push(tree);
    }
    for (n, item) in from.items.iter().enumerate().filter(|(_, it)| !matches!(it.source, Source::Common)) {
        let earlier = from.items.iter().take(n).filter(|it| !matches!(it.source, Source::Common));
        if let Some(e) = earlier.into_iter().find_map(|e| exposure_conflict(item, e)) {
            return Err(e.or_at(item.at));
        }
    }
    Ok(from)
}

/// The `<table reference>` `r`, its first column at `start` of the FROM row.
pub(super) fn bind_reference(b: Bounds<'_>, r: &TableReference, start: usize, from: &mut From) -> Result<Tree> {
    let item = match r {
        TableReference::Table(t) => from_item(b, t, start).or_at(t.table.at)?,
        TableReference::Derived(d) => {
            if d.lateral {
                super::subquery::lateral_derived(b, d, start, from)?
            } else {
                derived(b, d, start).or_at(d.query.at)?
            }
        }
        TableReference::Joined(j) => return bind_join(b, j, start, from).or_at(j.at),
        TableReference::Unnest(u) => unnest_item(b, u, start, from).or_at(u.at)?,
        TableReference::Json(j) => super::json::json_table_item(b, j, start, from).or_at(j.at)?,
        TableReference::Recognized(r) => super::pattern::recognized(b, r, start).or_at(r.at)?,
        TableReference::Polymorphic(p) => match super::builtin_table::builtin_item(b, p, start, from).or_at(p.at)? {
            Some(item) => item,
            None => return super::ptf::ptf_reference(b, p, start, from),
        },
        TableReference::Graph(g) => super::graph::graph_table_item(b, g, start, from).or_at(g.at)?,
        TableReference::Hybrid(h) => super::hybrid_search::hybrid_item(b, h, start)?,
        TableReference::Gql(g) => derived(b, &super::gql::derived_of(b.cx, g).or_at(g.at)?, start).or_at(g.at)?,
        TableReference::Delta(d) => super::delta::delta_item(&b, d, start).or_at(d.at)?,
    };
    from.items.push(item);
    Ok(Tree::Item(from.items.len().saturating_sub(1)))
}

/// The table or view `t` names, its first column at `offset` of the FROM
/// row. It exists and may be read as the Syntax Rule `clause` requires,
/// and its columns are renamed by a derived column list [ISO/IEC 9075:1992
/// §6.3 SR6, SR7]. An error binding a view's query is placed at the view's
/// name, not in the view's own text.
pub(super) fn from_item(b: Bounds<'_>, t: &NamedTable, offset: usize) -> Result<FromItem> {
    // [ISO/IEC 9075-2:2023 §7.17 SR3i, §7.6 SR9a i] A query name in scope
    // names no table.
    if let Some(query) = with::query_item(b, t, offset)? {
        return super::system_time::unversioned(t).map(|()| query);
    }
    // [ISO/IEC 9075-2:2023 §7.6 SR9a ii] Nor does a transition table name.
    if let Some(transition) = super::triggers::transition_item(&b, t, offset) {
        return super::system_time::unversioned(t).map(|()| transition);
    }
    let cx = b.cx;
    let (name, correlation) = super::views::public_view(cx.db, &t.table, cx.schema).unwrap_or_else(|| (qualify(&t.table, cx.schema), None));
    let Named { desc, source } = named(cx.db, &name, Reader::of(&cx)).map_err(|e| SqlError { pos: None, ..e })?;
    if cx.purpose == Purpose::Constraint {
        // [ISO/IEC 9075:1992 §11.9 AR1] A constraint needs REFERENCES, not
        // SELECT. It is on each column it names [AR1a] (`Binder::note`), or
        // on one at least, if it names none [AR1b].
        super::referencing::table_read(&cx, &name)?;
    } else if !matches!(source, Source::System(_)) {
        // [ISO/IEC 9075:1992 §21.1] SELECT on a system table is PUBLIC's.
        require(cx.db, cx.who(), &desc, &Actions { select: true, ..Actions::default() }, b.clause)?;
        if t.only {
            super::hierarchy::only_allowed(cx.db, cx.who(), &desc, "§7.6 AR1b ii 2").or_at(t.table.at)?;
        }
    }
    // A triggered action's statement sees what its trigger saw, and a
    // procedure body's what the procedure saw.
    let horizon = if cx.params.horizoned() { cx.params.horizon() } else { cx.horizon };
    let (desc, source) = seen(horizon, &name, (desc, source));
    let (mut desc, source) = super::system_time::system_time_source(&b, (&name, desc, source), t.system_time.as_deref())?;
    let source = super::referenceable::hierarchical(cx.db, (&name, source), (t.only, Reader::of(&cx)))?;
    if let Some(names) = &t.columns {
        renamed(&mut desc.columns, names)?;
    }
    let family = super::hierarchy::family_of(cx.db, (&name, &desc, &source), t.only);
    Ok(FromItem {
        table: name,
        at: t.table.at,
        correlation: t.correlation.clone().or(correlation),
        desc,
        offset,
        source,
        nullable: false,
        common: Vec::new(),
        drawn: None,
        family,
    })
}

/// [ISO/IEC 9075:1992 §6.3 SR6, SR7] `columns` named as the derived
/// column list `names` says, with one name each and none twice.
pub(super) fn renamed(columns: &mut [ColumnDesc], names: &[String]) -> Result<()> {
    if names.len() != columns.len() {
        return Err(rule(format!("[ISO/IEC 9075:1992 §6.3 SR7] {} column names for {} columns", names.len(), columns.len())));
    }
    for (n, name) in names.iter().enumerate() {
        if names.iter().take(n).any(|earlier| earlier == name) {
            return Err(rule(format!("[ISO/IEC 9075:1992 §6.3 SR6] column {name} is named twice")));
        }
    }
    for (c, name) in columns.iter_mut().zip(names) {
        c.name.clone_from(name);
    }
    Ok(())
}

/// [ISO/IEC 9075:1992 §11.11 GR2, note] Base table `name`, of `desc` and
/// read from `source`, as `horizon` sees it. If it sees fewer columns than
/// the table has, it is read as an updatable view of those is, its first
/// columns, so its rows keep every column at its place.
fn seen(horizon: &Horizon, name: &QualifiedName, (desc, source): (TableDesc, Source)) -> (TableDesc, Source) {
    let Some(width) = horizon.width(name).filter(|&w| w < desc.columns.len() && matches!(source, Source::Table)) else {
        return (desc, source);
    };
    let mut first = desc.clone();
    first.columns.truncate(width);
    let base = ViewBase { base: desc, map: (0..width).collect(), own: None, cond: None, below: None };
    (first, Source::Base(Box::new(base)))
}

/// [ISO/IEC 9075:1992 §6.3, §7.11] A `<derived table>`, its first column at
/// `offset`. Its query is bound as a subquery of the query's own enclosing
/// query, if it has one. Its columns are named by the derived column list
/// or as the query names them, and an unnamed column by its position.
pub(super) fn derived(b: Bounds<'_>, d: &DerivedTable, offset: usize) -> Result<FromItem> {
    let nesting = match b.outer {
        Some(outer) => Nesting::Subquery { outer, result: None },
        None => Nesting::Query,
    };
    // [ISO/IEC 9075-2:2023 §6.14 SR1] None of its rows draws a value.
    let bound = bind_query_expression(Context { draws: false, ..b.cx }, &d.query.query, &nesting)?;
    let mut columns: Vec<ColumnDesc> = bound.columns.iter().enumerate().map(|(k, c)| column_of(k, c)).collect();
    if let Some(names) = &d.columns {
        renamed(&mut columns, names)?;
    }
    let name = QualifiedName { auth: String::new(), ident: d.correlation.clone() };
    let desc = TableDesc {
        periods: Vec::new(),
        typed: None,
        name: name.clone(),
        columns,
        constraints: Vec::new(),
        engine: String::new(),
        options: Vec::new(),
        generation: 0,
        temporary: None,
        span: 0,
    };
    Ok(FromItem {
        table: name,
        at: d.query.at,
        correlation: Some(d.correlation.clone()),
        desc,
        offset,
        source: Source::Derived(bound.plan),
        nullable: false,
        common: Vec::new(),
        drawn: None,
        family: Vec::new(),
    })
}

/// Column `k` of a derived table, of the column `c` of its query. It is
/// named as its query names it, or by its position if it does not.
pub(super) fn column_of(k: usize, c: &OutColumn) -> ColumnDesc {
    ColumnDesc {
        name: c.name.clone().unwrap_or_else(|| format!("#{}", k.saturating_add(1))),
        data_type: c.data_type.clone(),
        not_null: c.not_null,
        default: None,
        domain: None,
        collation: c.collation.clone(),
        generated: None,
    }
}

/// [ISO/IEC 9075:1992 §7.5] The joined table `j`, its first column at
/// `start`. Its operands and its condition or common columns are bound,
/// and the items of an operand an outer join may give nulls are marked so
/// [SR7, SR8].
fn bind_join(b: Bounds<'_>, j: &JoinedTable, start: usize, from: &mut From) -> Result<Tree> {
    let left = bind_reference(b, &j.left, start, from)?;
    let lw = width(&left, &from.items);
    let seen = from.lateral.len();
    from.lateral.extend(columns(&left, &from.items));
    let right = bind_reference(b, &j.right, start.saturating_add(lw), from);
    from.lateral.truncate(seen);
    let right = right?;
    if matches!(j.kind, JoinKind::Right | JoinKind::Full | JoinKind::Union) {
        let refused = "[ISO/IEC 9075-2:2023 §7.10 SR4] the second operand of a RIGHT or FULL join references its first in a lateral table";
        not_lateral(&right, &from.items, start..start.saturating_add(lw), refused)?;
    }
    let rw = width(&right, &from.items);
    let (mut cond, mut common) = (None, None);
    match (&j.on, j.natural) {
        (Some(JoinSpecification::On(c)), _) => cond = Some(bind_on(b, c, (&left, &right), start, from)?),
        (Some(JoinSpecification::Using(names)), _) => {
            (cond, common) = natural(
                (j, b.cx.db, b.cx.collation),
                Some(names),
                (&left, &right),
                (start, start.saturating_add(lw).saturating_add(rw)),
                from,
            )?;
        }
        (None, true) => {
            (cond, common) =
                natural((j, b.cx.db, b.cx.collation), None, (&left, &right), (start, start.saturating_add(lw).saturating_add(rw)), from)?;
        }
        (None, false) => {}
    }
    let partitioned = super::partitioned::bound(b, j, (&left, &right), (start, lw), from)?;
    super::partitioned::not_common(&partitioned, &from.items, j.at)?;
    let mark = |tree: &Tree, bound: &mut From| {
        let mut ids = Vec::new();
        tree_items(tree, &mut ids);
        for i in ids {
            if let Some(it) = bound.items.get_mut(i) {
                it.nullable = true;
            }
        }
    };
    if matches!(j.kind, JoinKind::Right | JoinKind::Full | JoinKind::Union) {
        mark(&left, from);
    }
    if matches!(j.kind, JoinKind::Left | JoinKind::Full | JoinKind::Union) {
        mark(&right, from);
    }
    Ok(Tree::Join(Box::new(Join { kind: j.kind, left, right, cond, common, partitioned })))
}

/// [ISO/IEC 9075:1992 §7.5 SR4] The `<join condition>` `c` of the joined
/// table of `left` and `right`, starting at `start`, over their columns
/// side by side. It may reference theirs [SR4a] and outer references, and
/// a set function only over an outer one [SR4b]. The columns it uses are
/// added to `from.used`.
fn bind_on(b: Bounds<'_>, c: &SearchCondition, (left, right): (&Tree, &Tree), start: usize, from: &mut From) -> Result<Cond> {
    let mut ids = Vec::new();
    tree_items(left, &mut ids);
    tree_items(right, &mut ids);
    ids.sort_by_key(|&i| from.items.get(i).map_or(0, |it| it.offset));
    let items: Vec<FromItem> = ids
        .iter()
        .filter_map(|&i| from.items.get(i))
        .map(|it| FromItem { offset: it.offset.saturating_sub(start), ..it.clone() })
        .collect();
    let local = |i: usize| ids.iter().position(|&x| x == i);
    let visible: Vec<(usize, usize)> =
        columns(left, &from.items).into_iter().chain(columns(right, &from.items)).filter_map(|(i, col)| Some((local(i)?, col))).collect();
    let names = items.iter().flat_map(FromItem::row_names).collect();
    let cx = b.cx;
    let binder = Binder::new(cx, b.outer, (items, names, visible), BTreeSet::new());
    let cond = binder.search_condition(
        c,
        Scope::Rows("[ISO/IEC 9075:1992 §7.5 SR4b] a set function in a <join condition> is over an outer reference"),
    )?;
    from.used.extend(binder.used.into_inner().into_iter().map(|p| p.saturating_add(start)));
    Ok(cond)
}

/// [X3.135-1986 §5.20 SR2, SR3; ISO/IEC 9075:1992 §6.3 SR3, SR4] The rule
/// two table references of one FROM clause break, if any. They break one
/// by the same exposed table, the same correlation name, or a correlation
/// name equal to an exposed table's.
fn exposure_conflict(a: &FromItem, b: &FromItem) -> Option<SqlError> {
    let same_name = |x: &String| rule(format!("[X3.135-1986 §5.20 SR3] correlation name {x} equals an exposed table identifier"));
    match (&a.correlation, &b.correlation) {
        // [ISO/IEC 9075-2:2023 §7.6 SR12b i 7] An implicit row pattern
        // output name, of no name, is distinct from every other.
        (None, None) => (a.table == b.table && !a.table.ident.is_empty())
            .then(|| rule(format!("[X3.135-1986 §5.20 SR2] table {} is exposed more than once", a.table))),
        (Some(x), Some(y)) => (x == y).then(|| rule(format!("[X3.135-1986 §5.20 SR3] correlation name {x} is used twice"))),
        (Some(x), None) => (*x == b.table.ident).then(|| same_name(x)),
        (None, Some(x)) => (*x == a.table.ident).then(|| same_name(x)),
    }
}

/// [X3.135-1986 §5.20; ISO/IEC 9075:1992 §7.4 GR1] The plan of the table
/// references `trees`. It is their product, in FROM order, with each
/// collection derived table over the rows it reads (`binder/unnest.rs`).
/// Each scan is told which of its columns the query uses.
pub(super) fn from_plan(binder: &Binder<'_>, trees: &[Tree]) -> Result<LogicalPlan> {
    let mut plan: Option<Placed> = None;
    for tree in trees {
        plan = Some(placed(binder, tree, plan)?);
    }
    plan.map(|p| p.plan).ok_or_else(|| rule("[X3.135-1986 §5.20 Format] a <from clause> has at least one <table reference>"))
}

/// The plan of a table, view or derived table `it`.
pub(super) fn leaf(binder: &Binder<'_>, it: &FromItem) -> Result<LogicalPlan> {
    let used = binder.used.borrow();
    let end = it.offset.saturating_add(it.width());
    let item_names =
        binder.names.get(it.offset..end).ok_or_else(|| SqlError::new(Code::Api, "[DESIGN] the FROM row lost a column name"))?;
    let mut needed: Vec<usize> = used.range(it.offset..end).map(|p| p.saturating_sub(it.offset)).collect();
    Ok(match &it.source {
        Source::Table if !it.family.is_empty() => super::hierarchy::family_plan(binder.db, it, item_names, &needed),
        Source::Table => LogicalPlan::Scan { table: it.table.clone(), names: item_names.to_vec(), needed, located: false },
        // The views' conditions read columns of their own.
        Source::Base(vb) => {
            if let Some(c) = &vb.cond {
                cond_columns(c, &mut needed);
            }
            needed.sort_unstable();
            needed.dedup();
            let scan = LogicalPlan::Scan { table: vb.base.name.clone(), names: item_names.to_vec(), needed, located: false };
            match &vb.cond {
                Some(cond) => LogicalPlan::Filter { cond: cond.clone(), input: Box::new(scan) },
                None => scan,
            }
        }
        Source::Derived(view) => view.clone(),
        Source::Common => return Err(SqlError::new(Code::Api, "[DESIGN] common columns are a join's, not a table's")),
        Source::Unnest(_) => return Err(SqlError::new(Code::Api, "[DESIGN] a collection derived table is planned over its input")),
        Source::Argument => {
            return Err(SqlError::new(Code::Api, "[DESIGN] a table argument's range variable is planned by its group's first item"));
        }
        Source::System(table) => {
            let read = SystemRead { table: Arc::clone(table), user: binder.user.cell.auth.to_owned(), own: binder.own.clone() };
            LogicalPlan::System { read, names: item_names.to_vec() }
        }
    })
}
