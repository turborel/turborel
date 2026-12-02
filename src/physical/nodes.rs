//! \[DESIGN\] The physical plans of single logical nodes, each built apart
//! from `build_node`, here too, which only chooses among them. A walk of the plan
//! recurs through `build_node` once for each level. A debug build gives
//! every plan value a function makes a stack slot of its own, so the frame
//! it recurs through must hold none. Then a statement nested to
//! `MAX_NESTING_DEPTH` is planned within half the default stack (RULES.md
//! R-CF-6).

use std::sync::Arc;

use super::streamed::Grouping;
use super::{Built, PhysicalPlanner, Plan, TableRead, goals, of_left};
use crate::functions::XmlFilter;
use crate::logical::{Cond, Expr, Fixpoint, Limit, LogicalPlan, Polymorphic, SetOp, SortKey, Unnest, render_expr};
use crate::system::SystemRead;

impl PhysicalPlanner<'_> {
    /// Build `logical` as it is. A chain of products below it is not
    /// reordered (`build_node` of its operands), but others are. The first
    /// rows a FETCH FIRST reads pass to the inputs of a node that gives its
    /// rows as it reads them, divided as it loses or makes rows, and stop
    /// at any other (`physical/goals.rs`).
    pub(super) fn build_node(&self, logical: &LogicalPlan, want: &[SortKey]) -> Built {
        if self.first.is_some() && !goals::passes(logical) {
            return self.whole().build_node(logical, want);
        }
        match logical {
            LogicalPlan::Scan { table, names, needed, located } => {
                let read = TableRead { table, shown: self.showing(names), needed, located: *located, above: None };
                self.access(read, Vec::new(), want)
            }
            LogicalPlan::Filter { cond, input } => self.filter(cond, input, want, None),
            LogicalPlan::Product { left, right } => self.product(left, right, want),
            LogicalPlan::OuterJoin { kind, cond, left, right } => self.outer_join((*kind, cond), left, right, want),
            LogicalPlan::SemiJoin { anti, cond, left, right } => self.semi_join((*anti, cond), (left, right), want),
            LogicalPlan::MarkJoin(m) => self.mark_join(m, want),
            LogicalPlan::Aggregate { .. } => self.aggregate(logical, want),
            LogicalPlan::Project { exprs, input } => self.project(exprs, input, want),
            LogicalPlan::Distinct { input } => self.distinct(input, want),
            LogicalPlan::SetOp { .. } => self.set_operation(logical, want),
            LogicalPlan::System { read, .. } => Self::system(read),
            LogicalPlan::Values { rows, .. } => self.values(rows),
            LogicalPlan::Sort { keys, input } => self.sort(keys, input),
            LogicalPlan::Limit { limit, input } => self.limited(limit, input, want),
            LogicalPlan::Recursive { member, fixpoint, .. } => self.recursive(*member, fixpoint),
            LogicalPlan::WorkTable { member, .. } => Self::work_table(*member),
            LogicalPlan::Transition { rows, .. } => Built::unordered(Plan::Transition { rows: rows.clone() }),
            LogicalPlan::Unnest(u) => self.unnest(u),
            LogicalPlan::Window(w) => self.window(w, want),
            LogicalPlan::Recognize(r) => self.recognize(r),
            // Each input is read whole, in no order of its own. Its rows are
            // partitioned and ordered as the function says.
            LogicalPlan::Polymorphic(p) => Built::unordered(Plan::Polymorphic(Box::new(Polymorphic {
                call: Arc::clone(&p.call),
                arguments: p.arguments.clone(),
                inputs: p.inputs.iter().map(|input| self.build(input, &[]).plan).collect(),
                names: p.names.clone(),
            }))),
        }
    }

    /// The nested loop of `left` and `right`, which yields rows in the
    /// order of its left input.
    pub(super) fn product(&self, left: &LogicalPlan, right: &LogicalPlan, want: &[SortKey]) -> Built {
        let want_left = of_left(want, left.width());
        let est = self.estimating(|e| e.rows(left) * e.rows(right));
        let l = self.divided(|| self.per_row(est, left)).build_node(left, want_left);
        let r = self.whole().build_node(right, &[]);
        Built { plan: Plan::Product { left: Box::new(l.plan), right: Box::new(r.plan), est }, ordered: !want_left.is_empty() && l.ordered }
    }

    /// Duplicate elimination of `input`, which keeps the first occurrence,
    /// so order is kept. Of rows in the order of every column, each is
    /// compared with the one before (`physical/streamed.rs`).
    pub(super) fn distinct(&self, input: &LogicalPlan, want: &[SortKey]) -> Built {
        let est = self.estimating(|e| e.distinct_card(input)).rows;
        let keys: Vec<usize> = (0..input.width()).collect();
        let g = Grouping { input, keys: &keys, reads: None, groups: est, width: keys.len(), streamable: true };
        self.grouped(g, want, |rows, streamed| Plan::Distinct { input: Box::new(rows), est, streamed })
    }

    /// A system table's rows.
    pub(super) fn system(read: &SystemRead) -> Built {
        Built::unordered(Plan::System { read: read.clone() })
    }

    /// A table value constructor's rows, shown by EXPLAIN if it shows
    /// details.
    pub(super) fn values(&self, rows: &[Vec<Expr>]) -> Built {
        let row = |r: &Vec<Expr>| format!("({})", r.iter().map(|e| render_expr(e, &[])).collect::<Vec<_>>().join(", "));
        let detail = if self.shown { rows.iter().map(row).collect::<Vec<_>>().join(", ") } else { String::new() };
        Built::unordered(Plan::Values { rows: rows.to_vec(), detail })
    }

    /// OFFSET and FETCH FIRST of `input`. It keeps its input's order, the
    /// one `want` asks of it if it gives that. Of no ORDER BY, which rows it
    /// keeps is implementation-dependent [ISO/IEC 9075-2:2023 §7.17 GR5a].
    /// Its input is planned knowing how many of its first rows are read, if
    /// it is known.
    pub(super) fn limited(&self, limit: &Limit, input: &LogicalPlan, want: &[SortKey]) -> Built {
        let b = PhysicalPlanner { first: limit.read_rows(), fetch: limit.fetch.as_ref(), ..*self }.build(input, want);
        let est = self.estimating(|e| e.limit_card(limit, input)).rows;
        Built { plan: Plan::Limit { limit: limit.clone(), input: Box::new(b.plan), est }, ordered: b.ordered }
    }

    /// The rows of member `member` of a recursive stratum, its members'
    /// queries each planned.
    pub(super) fn recursive(&self, member: usize, fixpoint: &Fixpoint<LogicalPlan>) -> Built {
        Built::unordered(Plan::Recursive { member, fixpoint: fixpoint.map_ref(|p| self.plan(p)) })
    }

    /// The rows the iteration before gave member `member`.
    pub(super) fn work_table(member: usize) -> Built {
        Built::unordered(Plan::WorkTable { member, rows: None })
    }

    /// A collection derived table over its input, planned. Of XMLTABLE
    /// joined to the rows of a table, its input is filtered by its row
    /// pattern, which it implies (`implied_filter`).
    pub(super) fn unnest(&self, u: &Unnest<LogicalPlan>) -> Built {
        let filtered = implied_filter(u);
        let input = self.plan(filtered.as_deref().unwrap_or(&u.input));
        Built::unordered(Plan::Unnest(Box::new(u.with_input(|_| input))))
    }

    /// The set operation `op` of the plans `left`, whose order is kept,
    /// and `right`, estimated to give `est` rows. UNION ALL is an append of
    /// them, and UNION one without duplicates, in no order.
    pub(super) fn combined(op: SetOp, (all, compared, est): (bool, Option<usize>, f64), left: Built, right: Plan) -> Built {
        let (l, r) = (Box::new(left.plan), Box::new(right));
        if op != SetOp::Union {
            return Built { plan: Plan::SetOp { op, all, compared, left: l, right: r, est }, ordered: left.ordered };
        }
        let sum = Plan::summed(&l, &r);
        let append = Plan::Append { left: l, right: r, est: sum };
        Built::unordered(if all { append } else { Plan::Distinct { input: Box::new(append), est, streamed: false } })
    }
}

/// \[EXTENSION\] RULES.md D106. Take `u`, XMLTABLE of a row pattern of the
/// context item alone, joined to the rows of a table it is of, not LEFT.
/// The table is read with its row pattern as an implied filter
/// (`functions::XmlRowsOf`). A row it gives the empty sequence of gives no
/// row, so an XML index may find the others, each checked by XMLTABLE.
fn implied_filter(u: &Unnest<LogicalPlan>) -> Option<Box<LogicalPlan>> {
    let [Expr::Call(f, args)] = u.collections.as_slice() else { return None };
    if u.outer.is_some() {
        return None;
    }
    let XmlFilter::NoRows(_, rows) = f.0.xml_filter()? else { return None };
    // A table's own filter stays above the collection derived table.
    if !matches!(u.input, LogicalPlan::Scan { .. }) {
        return None;
    }
    let cond = Cond::Value(Expr::Call(rows, vec![args.first()?.clone()]));
    Some(Box::new(LogicalPlan::Filter { cond, input: Box::new(u.input.clone()) }))
}
