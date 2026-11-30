//! [ISO/IEC 9075-2:2023 §7.17 SR3h, SR3j] The rules of a potentially
//! recursive `<with list>` that its syntax decides. They are the query name
//! dependency graph of its elements and its strata [SR3j ii, v], each
//! stratum's anchors [vii, viii], and what the query of each recursive
//! element may be [ix, x].
//!
//! A query name of the list references its element unless a `<with
//! clause>` within the query has one of that name in scope there [SR3i].
//! A reference to a member of the stratum is allowed only in a `<from
//! clause>` of a `<query specification>` of the element's `<query
//! expression body>`, or of one of a derived table there [ix 5 B]; and not
//! twice in one `<query specification>` [ix 2], beside a set function of
//! its select list or HAVING clause [C], under INTERSECT ALL or EXCEPT ALL
//! [D], in the second operand of EXCEPT [E], or in an operand of an outer
//! join that may be null [F, G]. These keep each element's query monotone
//! in the stratum's tables, so it has a fixpoint [NOTE 317]. A UNION JOIN
//! is a FULL one on a condition never true, and is held to F as one.

use std::collections::BTreeSet;

use super::rule;
use super::set_functions::is_aggregate_call;
use crate::ast::{
    Correspondence, JoinKind, JoinSpecification, QueryExpression, QuerySpecification, SearchCondition, SetOperator, Subquery,
    TableReference, ValueExpression, WithElement, WithQuery,
};
use crate::db::State;
use crate::error::{Code, Result, SqlError};

mod queries;
pub(super) use queries::has_recursive_list;
use queries::{any_query, conditions, recognizes, row_values, selected};

/// [ISO/IEC 9075-2:2023 §7.17 SR3j v] A stratum of a potentially recursive
/// list, its elements by their places.
pub(super) struct Stratum {
    /// Its members' places, in the order written.
    pub(super) members: Vec<usize>,
    /// Whether its members are recursive [SR3j iv, vi].
    pub(super) recursive: bool,
}

/// [ISO/IEC 9075-2:2023 §7.17 SR3j ii] The query name dependency graph of
/// `w`. Of each element, by place, it gives the elements its query references.
pub(super) fn graph(w: &WithQuery) -> Vec<Vec<usize>> {
    let place = |name: &str| w.elements.iter().position(|e| e.name == name);
    w.elements
        .iter()
        .map(|e| {
            let mut on = Vec::new();
            e.query.for_each_named(&mut |t, query| {
                let referenced = (!query && t.table.auth.is_none()).then(|| place(&t.table.ident)).flatten();
                if let Some(j) = referenced.filter(|j| !on.contains(j)) {
                    on.push(j);
                }
            });
            on
        })
        .collect()
}

/// The nodes of `arcs` reached from `from` by one arc or more, through
/// nodes `kept` says are kept alone.
fn reached(arcs: &[Vec<usize>], from: usize, kept: &dyn Fn(usize) -> bool) -> BTreeSet<usize> {
    let next = |n: usize| arcs.get(n).into_iter().flatten().copied().filter(|&m| kept(m));
    let mut seen = BTreeSet::new();
    let mut todo: Vec<usize> = next(from).collect();
    while let Some(n) = todo.pop() {
        if seen.insert(n) {
            todo.extend(next(n));
        }
    }
    seen
}

/// [ISO/IEC 9075-2:2023 §7.17 SR3j v, GR2b] The strata of the graph
/// `arcs`, each after every stratum it depends on, as they are evaluated.
pub(super) fn strata(arcs: &[Vec<usize>]) -> Vec<Stratum> {
    let reach: Vec<BTreeSet<usize>> = (0..arcs.len()).map(|n| reached(arcs, n, &|_| true)).collect();
    let reaches = |a: usize, b: usize| reach.get(a).is_some_and(|r| r.contains(&b));
    let mut found: Vec<Stratum> = Vec::new();
    for n in 0..arcs.len() {
        if found.iter().any(|s| s.members.contains(&n)) {
            continue;
        }
        let members = (0..arcs.len()).filter(|&m| m == n || (reaches(n, m) && reaches(m, n))).collect();
        found.push(Stratum { members, recursive: reaches(n, n) });
    }
    let mut ordered = Vec::new();
    let mut placed = BTreeSet::new();
    while !found.is_empty() {
        let ready = |s: &Stratum| {
            s.members.iter().all(|&m| reach.get(m).into_iter().flatten().all(|r| placed.contains(r) || s.members.contains(r)))
        };
        let stratum = found.remove(found.iter().position(ready).unwrap_or(0));
        placed.extend(stratum.members.iter().copied());
        ordered.push(stratum);
    }
    ordered
}

/// Which operand of an anchor expression's UNION is its non-recursive
/// operand [ISO/IEC 9075-2:2023 §7.17 SR3j vii 1 B].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Side {
    /// The first.
    Left,
    /// The second.
    Right,
}

/// Where in an element's query a part of it is [ISO/IEC 9075-2:2023 §7.17
/// SR3j ix 5 B].
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    /// Of its `<query expression body>`. A reference to the stratum may be
    /// in its `<from clause>`s, a derived table's too.
    Body,
    /// Of a derived table of a `<from clause>` of the body. A reference may
    /// be in its own.
    Derived,
    /// Anywhere else. None may be there.
    Elsewhere,
}

/// [ISO/IEC 9075-2:2023 §7.17 SR3j] The rules of the queries of a
/// recursive stratum. They hold its members' names, and the database, whose
/// extension aggregates are set functions too.
pub(super) struct Rules<'w> {
    names: Vec<&'w str>,
    db: &'w State,
    /// The schema the names of the query are of, the SQL-path.
    schema: &'w str,
}

impl<'w> Rules<'w> {
    /// The rules of the stratum of `w`'s elements at `members`.
    pub(super) fn new((db, schema): (&'w State, &'w str), w: &'w WithQuery, members: &[usize]) -> Rules<'w> {
        let names = members.iter().filter_map(|&m| w.elements.get(m)).map(|e| e.name.as_str()).collect();
        Rules { names, db, schema }
    }

    /// Its members' names, for a message.
    fn listed(&self) -> String {
        self.names.join(", ")
    }

    /// How many references to the stratum `q` has, the query names of
    /// `scope` in scope.
    fn refs(&self, q: &'w QueryExpression, scope: &[&'w str]) -> usize {
        let (mut scope, mut n) = (scope.to_vec(), 0_usize);
        q.named_in(&mut scope, &mut |t, query| {
            if !query && t.table.auth.is_none() && self.names.contains(&t.table.ident.as_str()) {
                n = n.saturating_add(1);
            }
        });
        n
    }

    /// How many references to the stratum the `<table reference>` `r` has,
    /// the query names of `scope` in scope.
    fn reference_refs(&self, r: &'w TableReference, scope: &[&'w str]) -> usize {
        match r {
            TableReference::Table(t) => {
                let named = t.table.auth.is_none() && !scope.contains(&t.table.ident.as_str());
                usize::from(named && self.names.contains(&t.table.ident.as_str()))
            }
            TableReference::Derived(d) => self.refs(&d.query.query, scope),
            TableReference::Hybrid(_) | TableReference::Gql(_) | TableReference::Delta(_) => 0,
            TableReference::Unnest(u) => {
                let mut n = 0_usize;
                for v in &u.collections {
                    v.for_each_subquery(&mut |s| n = n.saturating_add(self.refs(&s.query, scope)));
                }
                n
            }
            TableReference::Json(j) => {
                let mut n = 0_usize;
                for v in j.operands() {
                    v.for_each_subquery(&mut |s| n = n.saturating_add(self.refs(&s.query, scope)));
                }
                n
            }
            TableReference::Graph(g) => {
                let mut n = 0_usize;
                g.for_each_subquery(&mut |s| n = n.saturating_add(self.refs(&s.query, scope)));
                n
            }
            TableReference::Recognized(r) => {
                let mut n = self.reference_refs(&r.input, scope);
                r.clause.for_each_subquery(&mut |s| n = n.saturating_add(self.refs(&s.query, scope)));
                n
            }
            TableReference::Polymorphic(p) => {
                let mut n = 0_usize;
                let subqueries = p.invocation.subqueries(&mut |t| {
                    let named = t.table.auth.is_none() && !scope.contains(&t.table.ident.as_str());
                    n = n.saturating_add(usize::from(named && self.names.contains(&t.table.ident.as_str())));
                });
                subqueries.into_iter().fold(n, |n, s| n.saturating_add(self.refs(&s.query, scope)))
            }
            TableReference::Joined(j) => {
                let mut n = self.reference_refs(&j.left, scope).saturating_add(self.reference_refs(&j.right, scope));
                if let Some(JoinSpecification::On(c)) = &j.on {
                    c.for_each_subquery(&mut |s| n = n.saturating_add(self.refs(&s.query, scope)));
                }
                n
            }
        }
    }

    /// [ISO/IEC 9075-2:2023 §7.17 SR3j ix, x] Checks the query of `e`, a
    /// member of the stratum.
    pub(super) fn check(&self, e: &'w WithElement) -> Result<()> {
        if any_query(&e.query, &recognizes) {
            return Err(rule(format!(
                "[ISO/IEC 9075-2:2023 §7.17 SR3f] recursive query {} contains no <row pattern measures> and no <row pattern common syntax>",
                e.name
            ))
            .or_at(e.at));
        }
        if e.query.ordered().is_some_and(|o| o.fetch.is_some()) {
            return Err(rule(format!("[ISO/IEC 9075-2:2023 §7.17 SR3j ix 3] recursive query {} has no FETCH FIRST", e.name)).or_at(e.at));
        }
        self.query(&e.query, (Place::Body, &mut Vec::new())).map_err(|(clause, what)| {
            rule(format!("[ISO/IEC 9075-2:2023 §7.17 {clause}] query {} references {} {what}", e.name, self.listed())).or_at(e.at)
        })
    }

    /// `check` of `q`, at `place` in the element's query, the query names
    /// of `scope` in scope there.
    fn query(&self, q: &'w QueryExpression, (place, scope): (Place, &mut Vec<&'w str>)) -> Checked {
        if self.refs(q, scope) == 0 {
            return Ok(());
        }
        if place == Place::Elsewhere {
            return Err(("SR3j ix 5 B", "outside a <from clause> of its <query expression body> or of a derived table there"));
        }
        if simply_all(q) {
            return Err(("SR3j ix 5 D", "in a <query expression body> with INTERSECT ALL or EXCEPT ALL"));
        }
        match q {
            QueryExpression::With(w) => self.with(w, (place, scope)),
            QueryExpression::SetOp(s) => {
                if s.op == SetOperator::Except && self.refs(&s.right, scope) > 0 {
                    return Err(("SR3j ix 5 E", "in the second operand of EXCEPT"));
                }
                self.query(&s.left, (place, scope))?;
                self.query(&s.right, (place, scope))
            }
            QueryExpression::Values(rows) => {
                let mut subqueries = Vec::new();
                for v in row_values(rows) {
                    v.for_each_subquery(&mut |s| subqueries.push(s));
                }
                self.elsewhere(subqueries, scope)
            }
            QueryExpression::Spec(spec) => self.spec(spec, (place, scope)),
            QueryExpression::Ordered(o) => {
                if o.fetch.is_some() {
                    return Err(("SR3j ix 4", "in a query expression with FETCH FIRST"));
                }
                self.query(&o.body, (place, scope))
            }
        }
    }

    /// `query` of a `<with clause>` within the element's query. Its
    /// elements' queries are anywhere else, and its body is where it is.
    fn with(&self, w: &'w WithQuery, (place, scope): (Place, &mut Vec<&'w str>)) -> Checked {
        let base = scope.len();
        if w.recursive {
            scope.extend(w.elements.iter().map(|e| e.name.as_str()));
        }
        for e in &w.elements {
            self.query(&e.query, (Place::Elsewhere, scope))?;
            if !w.recursive {
                scope.push(&e.name);
            }
        }
        let body = self.query(&w.body, (place, scope));
        scope.truncate(base);
        body
    }

    /// `query` of the `<query specification>` `spec`.
    fn spec(&self, spec: &'w QuerySpecification, (place, scope): (Place, &mut Vec<&'w str>)) -> Checked {
        let te = &spec.table_expression;
        let refs: usize = te.from.iter().map(|r| self.reference_refs(r, scope)).sum();
        if refs > 1 {
            return Err(("SR3j ix 2, x", "twice in one <query specification>, so it is not linearly recursive"));
        }
        for r in &te.from {
            self.reference(r, (place, scope))?;
        }
        let mut subqueries = Vec::new();
        for c in te.where_clause.iter().chain(&te.having) {
            c.for_each_subquery(&mut |s| subqueries.push(s));
        }
        for v in selected(spec) {
            v.for_each_subquery(&mut |s| subqueries.push(s));
        }
        self.elsewhere(subqueries, scope)?;
        if refs > 0 && self.aggregated(spec) {
            return Err(("SR3j ix 5 C", "in a <query specification> with a set function in its select list or HAVING clause"));
        }
        if refs > 0 && selected(spec).into_iter().any(has_window_function) {
            return Err(("SR3j ix 5 C II", "in a <query specification> with a window function in its select list"));
        }
        Ok(())
    }

    /// `query` of each of `subqueries`, none of which may reference the
    /// stratum.
    fn elsewhere(&self, subqueries: Vec<&'w Subquery>, scope: &[&'w str]) -> Checked {
        subqueries.into_iter().try_for_each(|s| self.query(&s.query, (Place::Elsewhere, &mut scope.to_vec())))
    }

    /// Whether the select list or HAVING clause of `spec` contains a set
    /// function [ISO/IEC 9075-2:2023 §7.17 SR3j ix 5 C].
    fn aggregated(&self, spec: &QuerySpecification) -> bool {
        let having = spec.table_expression.having.as_ref();
        selected(spec).into_iter().any(|v| self.has_set_function(v)) || having.is_some_and(|c| self.condition_has_set_function(c))
    }

    /// `query` of the `<table reference>` `r` of a `<from clause>` at
    /// `place`.
    fn reference(&self, r: &'w TableReference, (place, scope): (Place, &mut Vec<&'w str>)) -> Checked {
        match r {
            TableReference::Table(_) | TableReference::Hybrid(_) | TableReference::Gql(_) | TableReference::Delta(_) => Ok(()),
            TableReference::Derived(d) => {
                let inner = if place == Place::Body { Place::Derived } else { Place::Elsewhere };
                self.query(&d.query.query, (inner, scope))
            }
            TableReference::Unnest(u) => {
                let mut subqueries = Vec::new();
                for v in &u.collections {
                    v.for_each_subquery(&mut |s| subqueries.push(s));
                }
                self.elsewhere(subqueries, scope)
            }
            TableReference::Json(j) => {
                let mut subqueries = Vec::new();
                for v in j.operands() {
                    v.for_each_subquery(&mut |s| subqueries.push(s));
                }
                self.elsewhere(subqueries, scope)
            }
            TableReference::Graph(g) => self.elsewhere(graph_subqueries(g), scope),
            TableReference::Recognized(r) => {
                let mut subqueries = Vec::new();
                r.clause.for_each_subquery(&mut |s| subqueries.push(s));
                self.reference(&r.input, (place, scope))?;
                self.elsewhere(subqueries, scope)
            }
            // A table argument that names a member is a <query name> in
            // the <from clause>; its subqueries are not derived tables
            // [SR3j ix 5 B].
            TableReference::Polymorphic(p) => self.elsewhere(p.invocation.subqueries(&mut |_| {}), scope),
            TableReference::Joined(j) => {
                let (left, right) = (self.reference_refs(&j.left, scope), self.reference_refs(&j.right, scope));
                let refused = match j.kind {
                    JoinKind::Full | JoinKind::Union => left.saturating_add(right) > 0,
                    JoinKind::Left => right > 0,
                    JoinKind::Right => left > 0,
                    JoinKind::Cross | JoinKind::Inner => false,
                };
                if refused {
                    let clause = if j.natural { "SR3j ix 5 G" } else { "SR3j ix 5 F" };
                    return Err((clause, "in an operand of a FULL, LEFT or RIGHT join whose rows may be given nulls"));
                }
                let mut subqueries = Vec::new();
                if let Some(JoinSpecification::On(c)) = &j.on {
                    c.for_each_subquery(&mut |s| subqueries.push(s));
                }
                self.elsewhere(subqueries, scope)?;
                self.reference(&j.left, (place, scope))?;
                self.reference(&j.right, (place, scope))
            }
        }
    }

    /// Whether `v` contains a set function, in a subquery too.
    fn has_set_function(&self, v: &ValueExpression) -> bool {
        let mut found = v.any(&|e| is_aggregate_call(e, (self.db, self.schema)));
        v.for_each_subquery(&mut |s| found = found || any_query(&s.query, &|q| self.own_set_function(q)));
        found
    }

    /// Whether `c` contains a set function, in a subquery too.
    fn condition_has_set_function(&self, c: &SearchCondition) -> bool {
        let mut found = false;
        c.for_each_value(&mut |v| found = found || v.any(&|e| is_aggregate_call(e, (self.db, self.schema))));
        c.for_each_subquery(&mut |s| found = found || any_query(&s.query, &|q| self.own_set_function(q)));
        found
    }

    /// Whether a value expression of `q` itself, not of a query nested in
    /// it, is or has a set function.
    fn own_set_function(&self, q: &QueryExpression) -> bool {
        let agg = |v: &ValueExpression| v.any(&|e| is_aggregate_call(e, (self.db, self.schema)));
        match q {
            QueryExpression::Spec(spec) => {
                let mut found = selected(spec).into_iter().any(agg);
                for c in conditions(spec) {
                    c.for_each_value(&mut |v| found = found || agg(v));
                }
                found
            }
            QueryExpression::Values(rows) => row_values(rows).into_iter().any(agg),
            // Its sort keys and counts hold none [§7.17 SR26b].
            QueryExpression::SetOp(_) | QueryExpression::With(_) | QueryExpression::Ordered(_) => false,
        }
    }

    /// [ISO/IEC 9075-2:2023 §7.17 SR3j vii 1] Which operand of the UNION
    /// of `e`'s query is its non-recursive operand, if `e`'s query is an
    /// anchor expression. An anchor whose UNION is CORRESPONDING without BY
    /// is not supported. Nor is one whose UNION lies deeper in its body.
    pub(super) fn anchor(&self, e: &'w WithElement) -> Result<Option<Side>> {
        let (mut q, mut scope) = (&e.query, Vec::new());
        // [SR3j vii 1 A] Its body, after its <with clause> and before its
        // ORDER BY and OFFSET, which it simply contains.
        loop {
            q = match q {
                QueryExpression::With(w) => {
                    scope.extend(w.elements.iter().map(|x| x.name.as_str()));
                    &w.body
                }
                QueryExpression::Ordered(o) => &o.body,
                QueryExpression::SetOp(_) | QueryExpression::Spec(_) | QueryExpression::Values(_) => break,
            };
        }
        let QueryExpression::SetOp(s) = q else { return Ok(None) };
        let side = match (s.op, self.refs(&s.left, &scope), self.refs(&s.right, &scope)) {
            (SetOperator::Union, 0, _) => Some(Side::Left),
            (SetOperator::Union, _, 0) => Some(Side::Right),
            (SetOperator::Union | SetOperator::Except | SetOperator::Intersect, _, _) => None,
        };
        if side.is_some() && matches!(s.corresponding, Correspondence::Names) {
            return Err(unsupported(
                "an anchor expression whose UNION is CORRESPONDING without BY [ISO/IEC 9075-2:2023 §7.17 SR3j vii]",
                e,
            ));
        }
        if side.is_none() && self.anchored_within(q, &scope) {
            return Err(unsupported(
                "an anchor expression whose UNION is within its <query expression body> [ISO/IEC 9075-2:2023 §7.17 SR3j vii]",
                e,
            ));
        }
        Ok(side)
    }

    /// Whether an operand of `q`'s set operation, through set operations,
    /// is a UNION one of whose operands does not reference the stratum.
    fn anchored_within(&self, q: &'w QueryExpression, scope: &[&'w str]) -> bool {
        let QueryExpression::SetOp(s) = q else { return false };
        let union = |o: &'w QueryExpression| match o {
            QueryExpression::SetOp(x) => x.op == SetOperator::Union && (self.refs(&x.left, scope) == 0 || self.refs(&x.right, scope) == 0),
            QueryExpression::Spec(_) | QueryExpression::Values(_) | QueryExpression::With(_) | QueryExpression::Ordered(_) => false,
        };
        [&s.left, &s.right].into_iter().any(|o| self.refs(o, scope) > 0 && (union(o) || self.anchored_within(o, scope)))
    }

    /// [ISO/IEC 9075-2:2023 §7.17 SR3j vii, viii] Checks that the stratum
    /// of `members`, of the graph `arcs`, those of them at `anchors` its
    /// anchors, has one, and that every cycle of it has one.
    pub(super) fn anchored(&self, arcs: &[Vec<usize>], members: &[usize], anchors: &[usize]) -> Result<()> {
        if anchors.is_empty() {
            return Err(rule(format!(
                "[ISO/IEC 9075-2:2023 §7.17 SR3j vii] the recursive queries {} have no anchor: none is a UNION with an operand that references none of them",
                self.listed()
            )));
        }
        let kept = |n: usize| members.contains(&n) && !anchors.contains(&n);
        if members.iter().any(|&m| kept(m) && reached(arcs, m, &kept).contains(&m)) {
            return Err(rule(format!(
                "[ISO/IEC 9075-2:2023 §7.17 SR3j viii] a cycle of the recursive queries {} has no anchor",
                self.listed()
            )));
        }
        Ok(())
    }
}

/// The rule a part of a recursive element's query breaks, and how.
type Checked = std::result::Result<(), (&'static str, &'static str)>;

/// Code::Unsupported of `what`, of the element `e`.
fn unsupported(what: &str, e: &WithElement) -> SqlError {
    SqlError::new(Code::Unsupported, format!("{what} is not supported, as query {} is", e.name)).or_at(e.at)
}

/// [ISO/IEC 9075-2:2023 §7.17 SR3j ix 5 D] Whether the `<query expression
/// body>` of `q` simply contains INTERSECT ALL or EXCEPT ALL.
fn simply_all(q: &QueryExpression) -> bool {
    match q {
        QueryExpression::SetOp(s) => (s.all && s.op != SetOperator::Union) || simply_all(&s.left) || simply_all(&s.right),
        QueryExpression::With(w) => simply_all(&w.body),
        QueryExpression::Ordered(o) => simply_all(&o.body),
        QueryExpression::Spec(_) | QueryExpression::Values(_) => false,
    }
}

/// [ISO/IEC 9075-2:2023 §7.17 SR3j ix 5 C II] Whether `v` contains a
/// window function, in the select list of a subquery too.
fn has_window_function(v: &ValueExpression) -> bool {
    let mut found = v.any(&is_window);
    v.for_each_subquery(&mut |s| found = found || any_query(&s.query, &own_window_function));
    found
}

/// Whether the select list of `q` itself, not of a query nested in it, has
/// a window function.
fn own_window_function(q: &QueryExpression) -> bool {
    match q {
        QueryExpression::Spec(spec) => selected(spec).into_iter().any(|v| v.any(&is_window)),
        QueryExpression::Values(_) | QueryExpression::SetOp(_) | QueryExpression::With(_) | QueryExpression::Ordered(_) => false,
    }
}

/// Whether `e` is a window function.
fn is_window(e: &ValueExpression) -> bool {
    matches!(e, ValueExpression::Window(_))
}

/// The subqueries of the GRAPH_TABLE `g`'s conditions and values.
fn graph_subqueries(g: &crate::ast::GraphTable) -> Vec<&Subquery> {
    let mut subqueries = Vec::new();
    g.for_each_subquery(&mut |s| subqueries.push(s));
    subqueries
}
