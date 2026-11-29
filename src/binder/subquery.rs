//! [X3.135-1986 §5.24] `<subquery>`, bound. It is a query expression of its
//! own. Its column references are looked up in its own FROM clause first
//! and then, outward, in those of the queries that contain it, the most
//! local scope first [X3.135-1986 §5.7 SR3]. A reference found outward is
//! an "outer reference" [X3.135-1986 §5.7 SR4]. It is bound as a slot,
//! `Expr::Outer`, and the subquery keeps the expression over the enclosing
//! query's rows (or groups) that fills it (`logical/subquery.rs`).

mod lateral;
mod union;

pub(super) use lateral::lateral_derived;

use std::cell::RefCell;
use std::sync::Arc;

use super::composite::anonymous;
use super::composite::refinable;
use super::order_by::ordered_query;
use super::query::Nesting;
use super::set_functions::column_references;
use super::set_operations::bind_query_expression;
use super::{Binder, Context, NOT_AGGREGATED, OutColumn, Scope, rule};
use crate::ast::{
    self, ColumnSpecification, Composite, Literal, SearchCondition, SelectItem, SelectList, SetFunctionSpecification, TableName,
    ValueExpression, ValueSpecification,
};
use crate::error::{At, Result, SqlState};
use crate::functions::{AggregateFunction, AggregateRef, ArrayAggregate, Gathering, MultisetAggregate, RowOf, ScalarRef};
use crate::logical::{AggCall, Expr, LogicalPlan, SortKey, Subquery, render_expr};
use crate::value::collation::CollationRef;
use crate::value::types::{Field, MAX_ARRAY_CARDINALITY};
use crate::value::{DataType, Decimal, SortOrder};

/// The query a subquery is bound in, as its subquery sees it. It is the
/// binder, the scope the subquery's predicate is in, and the outer
/// references the subquery has made, in slot order.
pub(super) struct Outer<'a> {
    /// The enclosing query's binder.
    binder: &'a Binder<'a>,
    /// What its rows are where the subquery is, rows or groups.
    scope: Scope<'a>,
    /// The expressions, over its rows, that fill the subquery's slots.
    captured: RefCell<Vec<Expr>>,
}

impl<'a> Outer<'a> {
    /// The enclosing query's binder.
    pub(super) fn binder(&self) -> &'a Binder<'a> {
        self.binder
    }
}

/// What a subquery's rows are for, which decides what its select list
/// means.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Use {
    /// Values compared, of the subquery's degree [ISO/IEC 9075:1992 §7.11].
    Rows,
    /// An `<exists predicate>`, true if there are any rows. A select
    /// list of * stands for a literal [ISO/IEC 9075:1992 §7.9 SR3a].
    Exists,
}

/// Whether two outer expressions, each a column or a slot, are the same.
fn same_slot(a: &Expr, b: &Expr) -> bool {
    match (a, b) {
        (Expr::Column(x), Expr::Column(y)) | (Expr::Outer(x, _), Expr::Outer(y, _)) => x == y,
        (
            Expr::Column(_)
            | Expr::Outer(..)
            | Expr::Const(_)
            | Expr::Neg(_)
            | Expr::Arith(..)
            | Expr::Call(..)
            | Expr::Cast(..)
            | Expr::Domain(..)
            | Expr::Warned(..)
            | Expr::SortKey(..)
            | Expr::Dynamic(_)
            | Expr::Case(..)
            | Expr::Subquery(..)
            | Expr::Truth(_)
            | Expr::NextValue(_)
            | Expr::Invoked(_),
            _,
        ) => false,
    }
}

/// [X3.135-1986 §5.8 SR5, §5.21 SR3, §5.23 GR3; ISO/IEC 9075:1992 §6.5
/// SR4, SR5, §7.8 GR3] A set function over an outer reference `v`, the
/// only column reference of its argument. Its argument source is the
/// group of the query its column is of. It is bound there, as the
/// enclosing query sees it, and its value fills a slot here. It must be
/// in that query's select list, which it makes aggregated if it is not
/// grouped (`bind_selected`), or in a subquery of its HAVING clause.
pub(super) fn outer_aggregate(
    outer: &Outer<'_>,
    func: AggregateRef,
    (v, distinct): (&ValueExpression, bool),
    filter: Option<&SearchCondition>,
) -> Result<(Expr, DataType)> {
    if !outer.binder.is_outer_argument(v)? {
        aggregated_there(outer)?;
    }
    let (e, t) = outer.binder.aggregate(func, (Some(v), distinct), filter, outer.scope)?;
    let label = outer_label(&e, outer.scope);
    Ok((capture(outer, e, label), t))
}

/// [ISO/IEC 9075-2:2023 §6.9 SR6b, SR7, §10.9 SR14] The ordered set
/// function `sf` whose sort keys' columns, its aggregated column
/// references, are all outer references. It is of the query they are of,
/// whose groups its values or fraction are of too. It is bound there and
/// its value fills a slot here.
pub(super) fn outer_ordered(outer: &Outer<'_>, sf: &SetFunctionSpecification) -> Result<(Expr, DataType)> {
    if !outer.binder.keys_outer(sf)? {
        aggregated_there(outer)?;
    }
    let (e, t) = outer.binder.set_function(sf, outer.scope)?;
    let label = outer_label(&e, outer.scope);
    Ok((capture(outer, e, label), t))
}

/// [ISO/IEC 9075:1992 §6.5 SR5, §7.9 SR7] That a set function the
/// enclosing query of `outer` aggregates is where that query may have
/// one. That is its select list, which it makes aggregated if it is not
/// grouped, or a subquery of its HAVING clause.
fn aggregated_there(outer: &Outer<'_>) -> Result<()> {
    if let Scope::Select = outer.scope {
        outer.binder.aggregated.set(true);
        return Err(rule(format!("[ISO/IEC 9075:1992 §7.9 SR7] {NOT_AGGREGATED}")));
    }
    if let Scope::Rows(_) = outer.scope {
        return Err(rule(
            "[ISO/IEC 9075:1992 §6.5 SR5; X3.135-1986 §5.8 SR5, §5.21 SR3] a set function over an outer reference is allowed only in the select list of the query of its column, or in a <subquery> of its <having clause>",
        ));
    }
    Ok(())
}

/// [ISO/IEC 9075-2:2023 §6.9 SR3, SR6b] GROUPING of `args`, each an outer
/// reference. It is of the query their columns are of, as it sees them
/// where the subquery is, and its value fills a slot here.
pub(super) fn outer_grouping(outer: &Outer<'_>, args: &[ValueExpression]) -> Result<(Expr, DataType)> {
    let (e, t) = outer.binder.grouping_operation(args, outer.scope)?;
    let label = format!(
        "GROUPING({})",
        args.iter()
            .filter_map(|a| if let ValueExpression::Column(cs) = a { Some(written(cs)) } else { None })
            .collect::<Vec<_>>()
            .join(", ")
    );
    Ok((capture(outer, e, label), t))
}

/// The display name of the enclosing query's set function `e`, bound in
/// `scope`. It is its call as written there, or the name of its own slot.
fn outer_label(e: &Expr, scope: Scope<'_>) -> String {
    if let Expr::Outer(_, name) = e {
        return name.clone();
    }
    let (Expr::Column(c), Scope::Groups(g, _)) = (e, scope) else { return "<set function>".to_owned() };
    g.aggs.borrow().get(c.saturating_sub(g.columns.len())).map_or_else(|| "<set function>".to_owned(), |a| a.label.clone())
}

/// The slot of the enclosing query's expression `e` in the subquery
/// `outer` gives the values of, displayed as `name`. It is one already
/// made for it, or a new one.
pub(super) fn capture(outer: &Outer<'_>, e: Expr, name: String) -> Expr {
    let mut captured = outer.captured.borrow_mut();
    let slot = captured.iter().position(|c| same_slot(c, &e)).unwrap_or_else(|| {
        captured.push(e);
        captured.len().saturating_sub(1)
    });
    Expr::Outer(slot, name)
}

/// How a `<column specification>` was written, for display.
fn written(cs: &ColumnSpecification) -> String {
    match &cs.qualifier {
        Some(q) => format!("{}.{}", q.ident, cs.column),
        None => cs.column.clone(),
    }
}

impl Binder<'_> {
    /// [X3.135-1986 §5.7 SR3] `<column specification>` `cs` as a column of
    /// this query's FROM clause, the most local scope. It gives its position,
    /// type and whether it is NOT NULL. It gives none if no table here is a
    /// possible qualifier, so it is to be looked up outward. A qualifier here
    /// whose table lacks the column, or two possible qualifiers here, is an
    /// error.
    pub(super) fn local(&self, cs: &ColumnSpecification) -> Result<Option<(usize, DataType, bool)>> {
        let here = match &cs.qualifier {
            Some(q) => self.items.iter().any(|it| it.designated_by(q, self.schema)),
            None => self.visible_has(&cs.column),
        };
        if !here {
            return Ok(None);
        }
        let (item, i, col) = match &cs.qualifier {
            Some(q) => self.qualified(q, &cs.column)?,
            None => self.unqualified(&cs.column)?,
        };
        Ok(Some((self.note(item, i)?, col.data_type.clone(), col.not_null && !item.nullable)))
    }

    /// [X3.135-1986 §5.7] `<column specification>` `cs` where `scope` says.
    /// It is a column of this query, or an outer reference [SR4]. An outer
    /// reference is bound as a slot filled by the enclosing query's
    /// expression for it, which must be allowed where the subquery is. In a
    /// HAVING clause it must be a grouping column [X3.135-1986 §5.23 SR2].
    pub(super) fn column_expr(&self, cs: &ColumnSpecification, scope: Scope<'_>) -> Result<(Expr, DataType)> {
        self.column_at(cs, scope).or_at(cs.at)
    }

    /// `column_expr`, its errors not yet placed.
    fn column_at(&self, cs: &ColumnSpecification, scope: Scope<'_>) -> Result<(Expr, DataType)> {
        // [ISO/IEC 9075-2:2023 §7.17 SR26 d i 6] in a sort key, a name of a
        // result's column first.
        if let Some(v) = self.sort_named(cs) {
            return self.unnamed(|| self.value_expression(&v, scope));
        }
        if let Some(field) = self.catalog_chain(cs, scope)? {
            return Ok(field);
        }
        if let Some(field) = self.field_chain(cs, scope)? {
            return Ok(field);
        }
        if let Some(refined) = self.column_basis(cs, scope)? {
            return Ok(refined);
        }
        if let Some((pos, t, _)) = self.local(cs)? {
            return Ok((self.column_in(cs, (pos, &t), scope)?, t));
        }
        if let Some(variable) = self.graph_variable(cs, scope) {
            return Ok(variable);
        }
        let Some(outer) = self.outer else {
            // [ISO/IEC 9075-2:2023 §11.49 SR7f] the trigger's scope, which
            // encloses its action's.
            if let Some(field) = self.transition_variable(cs)? {
                return Ok(field);
            }
            // [ISO/IEC 9075-2:2023 §6.6 SR9a ii 1 C, SR9b i] the routine's, which
            // encloses its body's.
            if let Some(field) = self.sql_parameter(cs)? {
                return Ok(field);
            }
            // In no scope at all. The error is the one the lookup gives.
            let (pos, t) = self.resolve(cs)?;
            return Ok((self.column_in(cs, (pos, &t), scope)?, t));
        };
        let (e, t) = outer.binder.column_expr(cs, outer.scope)?;
        Ok((capture(outer, e, written(cs)), t))
    }

    /// [ISO/IEC 9075-2:2023 §6.9 SR6b] Whether the ordered set function
    /// `sf` is an enclosing query's. It is if its sort keys have a column
    /// reference, and each is an outer reference.
    pub(super) fn keys_outer(&self, sf: &SetFunctionSpecification) -> Result<bool> {
        let mut columns = Vec::new();
        sf.order_by.iter().for_each(|k| column_references(&k.key, &mut columns));
        if columns.is_empty() {
            return Ok(false);
        }
        for r in columns {
            if self.is_local(r)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The ordered set function `sf`, if it is an enclosing query's
    /// (`keys_outer`), bound there with its filter of no column. None if not.
    pub(super) fn outer_ordered(&self, sf: &SetFunctionSpecification) -> Result<Option<(Expr, DataType)>> {
        let Some(outer) = self.outer else { return Ok(None) };
        if !self.keys_outer(sf)? {
            return Ok(None);
        }
        self.outer_filter(sf.filter.as_deref())?;
        outer_ordered(outer, sf).map(Some)
    }

    /// Whether the argument `v` of a set function has an outer reference,
    /// that is, a column of no table of this query's FROM clause.
    pub(super) fn is_outer_argument(&self, v: &ValueExpression) -> Result<bool> {
        let mut columns = Vec::new();
        column_references(v, &mut columns);
        for r in columns {
            if !self.is_local(r)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether the column reference `r` references a column of a table of
    /// this query's FROM clause. It may do so as a column, or as the basis
    /// of the chain of a column of a row type and its fields [ISO/IEC
    /// 9075-2:2023 §6.6 SR9b iv 2].
    pub(super) fn is_local(&self, r: &ValueExpression) -> Result<bool> {
        if let ValueExpression::Column(cs) = r {
            return Ok(self.local(cs)?.is_some() || self.chain_basis(cs).is_some());
        }
        if let ValueExpression::Composite(c, at) = r
            && let Composite::Chain(parts) = &**c
            && let (Some(first), Some(second)) = (parts.first(), parts.get(1))
        {
            return Ok(self.row_basis((first, second), *at).is_some());
        }
        Ok(false)
    }

    /// The basis of `cs` if its first two `<identifier>`s name a column
    /// of a row type of a table of this query, and the rest that column's
    /// fields [ISO/IEC 9075-2:2023 §6.6 SR9b iv 2]. That is of three, or of
    /// four whose first may be the catalog's name.
    fn chain_basis(&self, cs: &ColumnSpecification) -> Option<ColumnSpecification> {
        let Some(TableName { auth: Some(second), ident: third, .. }) = &cs.qualifier else { return None };
        match &cs.catalog {
            Some(first) => self.row_basis((first, second), cs.at),
            None => self.row_basis((second, third), cs.at),
        }
    }

    /// The column `first`.`second`, written at `at`, if it is a column of
    /// a row type of a table of this query.
    pub(super) fn row_basis(&self, (first, second): (&str, &str), at: usize) -> Option<ColumnSpecification> {
        let qualifier = Some(TableName { auth: None, ident: first.to_owned(), at });
        let basis = ColumnSpecification { qualifier, column: second.to_owned(), catalog: None, at };
        matches!(self.local(&basis), Ok(Some((_, t, _))) if refinable(&t)).then_some(basis)
    }

    /// The column `name`, of no table named, written at `at`, if it is a
    /// refinable column of a table of this query [ISO/IEC 9075-2:2023 §6.6
    /// SR6, SR9b]. It is the basis, of length 1, of a chain it begins.
    pub(super) fn lone_basis(&self, name: &str, at: usize) -> Option<ColumnSpecification> {
        let basis = ColumnSpecification { qualifier: None, column: name.to_owned(), catalog: None, at };
        matches!(self.local(&basis), Ok(Some((_, t, _))) if refinable(&t)).then_some(basis)
    }

    /// [ISO/IEC 9075-2:2023 §6.6 SR9b, SR9c, SR11] `cs` of two or three
    /// `<identifier>`s whose first is a refinable column of this query, of
    /// no table named. The rest are its fields, attributes or methods in
    /// turn. None if its first is no such column, so it is a column's.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if it is also a column of the table its first names,
    /// as exactly one basis is [SR9c].
    fn column_basis(&self, cs: &ColumnSpecification, scope: Scope<'_>) -> Result<Option<(Expr, DataType)>> {
        let (first, rest) = match (&cs.catalog, &cs.qualifier) {
            (None, Some(TableName { auth: None, ident, .. })) => (ident, vec![cs.column.clone()]),
            (None, Some(TableName { auth: Some(a), ident, .. })) => (a, vec![ident.clone(), cs.column.clone()]),
            (Some(_), _) | (None, None) => return Ok(None),
        };
        if let ([method], Some(basis)) = (rest.as_slice(), self.extension_basis(first, cs.at))
            && !matches!(self.local(cs), Ok(Some(_)))
        {
            // A method of no argument of a column of a registered type (D87).
            let subject = ValueExpression::Column(basis);
            return self.extension_method((&subject, None), (method, cs.at), &[], scope).map(Some);
        }
        let Some(basis) = self.lone_basis(first, cs.at) else { return Ok(None) };
        if matches!(self.local(cs), Ok(Some(_))) {
            let written = written(cs);
            return Err(rule(format!(
                "[ISO/IEC 9075-2:2023 §6.6 SR9c] {written} is both a column of a table and a refinement of column {first}"
            )));
        }
        self.fields_of(&basis, &rest, scope).map(Some)
    }

    /// The column `basis` of a row type, then each of its `fields` in turn
    /// [ISO/IEC 9075-2:2023 §6.6 SR11, §6.16].
    pub(super) fn fields_of(&self, basis: &ColumnSpecification, fields: &[String], scope: Scope<'_>) -> Result<(Expr, DataType)> {
        let bound = self.column_expr(basis, scope)?;
        fields.iter().try_fold(bound, |b, f| self.refined(b, f).or_at(basis.at))
    }

    /// [ISO/IEC 9075-2:2023 §6.6 SR9b iv 2, v, SR9c] `cs` of four
    /// `<identifier>`s whose first may be the catalog's name. Its first two
    /// may instead name a column of a row type of a table of this query, and
    /// then the other two are that column's fields. None if they do not, so
    /// it is a column's. Exactly one of the two is its basis.
    fn catalog_chain(&self, cs: &ColumnSpecification, scope: Scope<'_>) -> Result<Option<(Expr, DataType)>> {
        let (Some(first), Some(TableName { auth: Some(second), ident: third, .. })) = (&cs.catalog, &cs.qualifier) else { return Ok(None) };
        let Some(basis) = self.row_basis((first, second), cs.at) else { return Ok(None) };
        if matches!(self.local(cs), Ok(Some(_))) {
            let column = &cs.column;
            let msg = format!(
                "[ISO/IEC 9075-2:2023 §6.6 SR9c] {first}.{second}.{third}.{column} is both a column of table {second}.{third} and a field of column {first}.{second}"
            );
            return Err(rule(msg));
        }
        self.fields_of(&basis, &[third.clone(), cs.column.clone()], scope).map(Some)
    }

    /// [ISO/IEC 9075-2:2023 §6.6 SR9b iv 2, SR9c, SR11] The `<identifier
    /// chain>` `parts`, four or more, at `at`, whose first is not the
    /// catalog's name. The second is a column of a row type of the table the
    /// first names, found in this query or, outward, in those containing
    /// it. The rest are its fields in turn.
    pub(super) fn chain(&self, parts: &[String], at: usize, scope: Scope<'_>) -> Result<(Expr, DataType)> {
        let (Some(first), Some(second)) = (parts.first(), parts.get(1)) else {
            return Err(rule("[ISO/IEC 9075-2:2023 §6.6] an identifier chain of a field reference has a column and a field"));
        };
        if let Some(basis) = self.row_basis((first, second), at) {
            return self.fields_of(&basis, parts.get(2..).unwrap_or_default(), scope);
        }
        // [§6.6 SR9b] A basis of length 1 is a refinable column of no table
        // named, the rest its fields, attributes or methods.
        if let Some(basis) = self.lone_basis(first, at) {
            return self.fields_of(&basis, parts.get(1..).unwrap_or_default(), scope);
        }
        let Some(outer) = self.outer else {
            let written = parts.join(".");
            let msg = format!(
                "[ISO/IEC 9075-2:2023 §6.6 SR9c] {written} has no basis: no table {first} in scope has a column {second} of a row type"
            );
            // Of four, its first is not the catalog's name either [ISO/IEC
            // 9075:1992 §5.4 SR20].
            return Err(if parts.len() == 4 { rule(msg).with_state(SqlState::INVALID_CATALOG_NAME) } else { rule(msg) });
        };
        let (e, t) = outer.binder.chain(parts, at, outer.scope)?;
        Ok((capture(outer, e, parts.join(".")), t))
    }

    /// [X3.135-1986 §5.24; ISO/IEC 9075:1992 §7.11] `<subquery>` `s` in
    /// `scope`, used as `usage` says, bound, with the types of its columns.
    /// SQL-92 lifts SQL-86's rules that a subquery has one column
    /// [X3.135-1986 §5.24 SR2a] and, when compared, no grouping [SR9].
    /// Only Entry SQL keeps them [ISO/IEC 9075:1992 §7.11, Leveling Rules].
    pub(super) fn subquery(&self, s: &ast::Subquery, scope: Scope<'_>, usage: Use) -> Result<(Arc<Subquery>, Vec<DataType>)> {
        self.subquery_at(s, scope, usage).or_at(s.at)
    }

    /// `subquery`, its errors not yet placed.
    fn subquery_at(&self, s: &ast::Subquery, scope: Scope<'_>, usage: Use) -> Result<(Arc<Subquery>, Vec<DataType>)> {
        self.subquery_columns(s, scope, usage).map(|(q, columns)| (q, columns.into_iter().map(|c| c.data_type).collect()))
    }

    /// `subquery`, its errors not yet placed, with its columns.
    pub(super) fn subquery_columns(&self, s: &ast::Subquery, scope: Scope<'_>, usage: Use) -> Result<(Arc<Subquery>, Vec<OutColumn>)> {
        self.subquery_of(s, scope, (usage, false))
    }

    /// [ISO/IEC 9075-4:2006 draft §11.2] `subquery_columns` of the rows of
    /// `s`, a value of a program, whose table value constructor `hosts` a
    /// function that possibly modifies SQL-data if so.
    pub(super) fn subquery_hosting(&self, s: &ast::Subquery, scope: Scope<'_>, hosts: bool) -> Result<(Arc<Subquery>, Vec<OutColumn>)> {
        self.subquery_of(s, scope, (Use::Rows, hosts))
    }

    /// `subquery_columns`' work.
    fn subquery_of(&self, s: &ast::Subquery, scope: Scope<'_>, (usage, hosts): (Use, bool)) -> Result<(Arc<Subquery>, Vec<OutColumn>)> {
        let cx = Context { hosts, ..self.context() };
        // [§7.9 SR3a] Under EXISTS, * is an arbitrary <literal>, here 1.
        let star = s.query.spec().is_some_and(|spec| matches!(spec.select_list, SelectList::Star));
        let result = (usage == Use::Exists && star).then(|| SelectItem {
            value: ValueExpression::Value(ValueSpecification::Literal(Literal::Exact(Decimal::new(1_i128, 0_u32)))),
            alias: None,
            at: s.at,
        });
        let outer = Outer { binder: self, scope, captured: RefCell::new(Vec::new()) };
        let nesting = Nesting::Subquery { outer: &outer, result };
        let bound = bind_query_expression(cx, &s.query, &nesting)?;
        self.note_subquery(s, &bound.columns);
        let subquery = Subquery::new(bound.plan, outer.captured.into_inner());
        Ok((Arc::new(subquery), bound.columns))
    }

    /// [ISO/IEC 9075-2:2023 §6.49 SR3, GR3] `<array value constructor by
    /// query>`. Its query is of degree one \[SR3a\]. It is aggregated as
    /// ARRAY_AGG aggregates, ordered by the `<order by clause>` it ends with,
    /// each `<sort key>` its one column [§7.17, NOTE 207]. Of no rows, it is
    /// an empty array.
    pub(super) fn array_query(&self, s: &ast::Subquery, scope: Scope<'_>) -> Result<(Expr, DataType)> {
        self.query_aggregate(s, scope, ("§6.49 SR3a", "ARRAY"), |element, orders, collations| {
            let func = ArrayAggregate { orders, collations, by_query: true };
            let result = super::composite::bounded(DataType::array(element.clone(), MAX_ARRAY_CARDINALITY))?;
            let label = format!("ARRAY({}{})", render_expr(&Expr::Column(0), &[]), func.label_suffix());
            Ok((AggregateRef(Arc::new(func)), result, label))
        })
    }

    /// The aggregate `made` makes, of the element type, the orders and the
    /// collations of the sort keys of the query `s`, of the row of each
    /// row's value and sort keys, over its rows sorted and limited first,
    /// if its query has OFFSET or FETCH FIRST, so its values are aggregated
    /// in its order [ISO/IEC 9075-2:2023 §6.49 NOTE 207, §6.34 GR4]; its
    /// query of degree one, as the rule `cited` of `word` says.
    pub(super) fn query_aggregate(
        &self,
        s: &ast::Subquery,
        scope: Scope<'_>,
        (cited, word): (&str, &str),
        made: impl FnOnce(&DataType, Vec<SortOrder>, Vec<Option<CollationRef>>) -> Result<(AggregateRef, DataType, String)>,
    ) -> Result<(Expr, DataType)> {
        let cx = self.context();
        let outer = Outer { binder: self, scope, captured: RefCell::new(Vec::new()) };
        let nesting = Nesting::Subquery { outer: &outer, result: None };
        let ordered = ordered_query(cx, &s.query, (&[], &nesting), cx.draws).or_at(s.at)?.limited();
        let own = ordered.all.get(..ordered.visible).unwrap_or_default();
        self.note_subquery(s, own);
        let [column] = own else {
            return Err(rule(format!("[ISO/IEC 9075-2:2023 {cited}] the query of {word} is of degree one, not {}", own.len())));
        };
        let element = column.data_type.clone();
        // Each row's value, then its value of each sort key.
        let mut fields = vec![Field { name: anonymous(0), data_type: element.clone(), unnamed: true }];
        let mut args = vec![Expr::Column(0)];
        for (i, k) in ordered.keys.iter().enumerate() {
            let data_type = ordered.all.get(k.column).map_or_else(|| element.clone(), |c| c.data_type.clone());
            fields.push(Field { name: anonymous(i.saturating_add(1)), data_type, unnamed: true });
            args.push(Expr::Column(k.column));
        }
        let arg = Expr::Call(ScalarRef(Arc::new(RowOf(DataType::row(fields)))), args);
        let orders = ordered.keys.iter().map(SortKey::order).collect();
        let (func, result, label) = made(&element, orders, ordered.collations)?;
        Ok(aggregated((func, arg, label), result, ordered.plan, outer))
    }

    /// [ISO/IEC 9075-2:2023 §6.52 SR1, SR4, GR3] `<multiset value
    /// constructor by query>`, its query of degree one \[SR4a\], or of
    /// `table`, `<table value constructor by query>`. Each row is the ROW of
    /// its columns, named as `anonymous` names them (UV076) \[SR1e\]. Of no
    /// ORDER BY \[SR1b, SR4b\], it is aggregated as COLLECT aggregates. Of no
    /// rows, it is an empty multiset.
    pub(super) fn multiset_query(&self, s: &ast::Subquery, table: bool, scope: Scope<'_>) -> Result<(Expr, DataType)> {
        let (word, rules) = if table { ("TABLE", ("§6.52 SR1b", "§6.52 SR1c")) } else { ("MULTISET", ("§6.52 SR4b", "§6.52 SR4a")) };
        if let ast::QueryExpression::Ordered(o) = &s.query
            && !o.order_by.is_empty()
        {
            let msg = format!("[ISO/IEC 9075-2:2023 {}] the query of {word} has no ORDER BY, as a multiset is unordered", rules.0);
            return Err(rule(msg).or_at(s.at));
        }
        let cx = self.context();
        let outer = Outer { binder: self, scope, captured: RefCell::new(Vec::new()) };
        let nesting = Nesting::Subquery { outer: &outer, result: None };
        let ordered = ordered_query(cx, &s.query, (&[], &nesting), cx.draws).or_at(s.at)?.limited();
        let own = ordered.all.get(..ordered.visible).unwrap_or_default();
        self.note_subquery(s, own);
        let (element, value) = match own {
            [column] if !table => (column.data_type.clone(), Expr::Column(0)),
            _ if !table => {
                return Err(rule(format!("[ISO/IEC 9075-2:2023 {}] the query of MULTISET is of degree one, not {}", rules.1, own.len())));
            }
            _ => {
                let fields =
                    own.iter().enumerate().map(|(i, c)| Field { name: anonymous(i), data_type: c.data_type.clone(), unnamed: true });
                let t = DataType::row(fields.collect());
                (t.clone(), Expr::Call(ScalarRef(Arc::new(RowOf(t))), (0..own.len()).map(Expr::Column).collect()))
            }
        };
        let label = format!("{word}({})", render_expr(&value, &[]));
        let arg = Expr::Call(
            ScalarRef(Arc::new(RowOf(DataType::row(vec![Field { name: anonymous(0), data_type: element.clone(), unnamed: true }])))),
            vec![value],
        );
        let result = super::composite::bounded(DataType::multiset(element))?;
        let func = AggregateRef(Arc::new(MultisetAggregate { kind: Gathering::Collect, by_query: true }));
        Ok(aggregated((func, arg, label), result, ordered.plan, outer))
    }
}

/// The subquery of one row and one column, the aggregate `func` of `arg`,
/// labelled `label`, over the rows `input`, of type `result`, its outer
/// references those of `outer`.
fn aggregated(
    (func, arg, label): (AggregateRef, Expr, String),
    result: DataType,
    input: LogicalPlan,
    outer: Outer<'_>,
) -> (Expr, DataType) {
    let agg = AggCall { func, arg: Some(arg), distinct: false, result: result.clone(), filter: None, distribution: None, label };
    let plan =
        LogicalPlan::Aggregate { groups: Vec::new(), collations: Vec::new(), aggs: vec![agg], seeds: Vec::new(), input: Box::new(input) };
    let subquery = Subquery::new(plan, outer.captured.into_inner());
    (Expr::Subquery(Arc::new(subquery), 0), result)
}
