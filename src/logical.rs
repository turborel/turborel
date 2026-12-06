//! \[DESIGN\] The logical plan, relational algebra over bound expressions.
//!
//! It says *what* to compute and knows nothing about storage, so rewrite
//! rules (optimizer.rs) can work on it without knowing which engine, index or
//! layout will be used. The physical planner (physical.rs) decides *how*.
//!
//! Columns are positions, and `names()` describes each node's output row.
//! A Scan outputs its table's columns. A Product outputs the left's, then
//! the right's. An Aggregate outputs its grouping columns, then one column
//! per set function.

mod counterparts;
mod dynamic;
mod expr;
mod fixpoint;
mod graph;
mod invoked;
mod limit;
mod mark;
mod pattern;
mod program;
mod ptf;
mod pushed;
pub(crate) mod raises;
mod render;
mod run;
mod same;
mod sets;
mod single;
mod sort_key;
mod subqueries;
mod subquery;
mod unnest;
mod window;

pub use counterparts::BaseColumn;
pub use dynamic::{Placing, filled, filled_cond, filled_cond_as, filled_expr, filled_expr_as, fixed_outer, warned};
pub use expr::{
    Cond, DomainChecks, Expr, Quantifier, Slot, Truth, and_all, cond_columns, expr_columns, map_cond_columns, map_cond_exprs,
    map_expr_columns, or_all, split_and,
};
pub use fixpoint::Fixpoint;
pub use graph::{
    CostShape, EDGE_COLUMNS, EdgeShape, ElementIdentity, ElementRead, ElementSource, EndShape, GraphMatch, GraphOptions, GraphSizing,
    GraphValue, IDENTITY_LENGTH, IdentityJson, PathFunction, PathShape, PatternShape, Prefilter, Pruning, RowsShape, SUBPATH_MARK,
    SegmentShape, TestShape, VERTEX_COLUMNS, VarShape, element_text, identity_item, identity_text, identity_type,
};
pub use invoked::Invocation;
pub use limit::{Fetch, Hints, Limit, Most, Search, SearchTarget, Strategy};
pub use mark::{MARK_COLUMN, MarkJoin};
pub use pattern::{Matching, Navigated, PatternAggregate, PatternValue, Recognize, RowsPerMatch, Skip, Slotted, Variable, WindowMatching};
pub(crate) use program::{
    Assign, Block, Branches, Called, Contained, Cursor, CursorAction, CursorStep, Declared, ForEach, Handled, Handler, Initial, Into, Leaf,
    Looped, Modified, Program, Repeating, Signal, Step, Target,
};
pub use ptf::Polymorphic;
pub use pushed::{compared_unpadded, compared_with_constant, disjuncts, in_list, like_bounds, pushed_conjuncts, told_conjuncts};
pub use raises::{MAX_JUDGED_DEPTH, Types, can_raise_typed, cond_can_raise_typed, plan_column_type};
pub use render::{column_name, render_cond, render_expr, render_groups, render_keys};
pub use run::{MAX_RUN_DEPTH, raises_of_no_row, run_constant};
pub use same::{same_cond, same_expr, same_held, same_value};
pub use sets::{IN_SET_LEAST, InSet, judged_by_sets};
pub use sort_key::SortKey;
pub use subquery::{Decorrelated, Subquery, bound_expr, cond_has_outer, expr_has_outer, map_plan_exprs, plan_has_outer};
pub use unnest::{Lateral, Unnest};
pub use window::{Bound, Exclusion, Frame, Marker, Nested, Offset, Pick, Units, Valued, Window, WindowCall, WindowKind};

use crate::catalog::QualifiedName;
use crate::exec::TransitionRows;
use crate::functions::AggregateRef;
use crate::storage::Row;
use crate::system::SystemRead;
use crate::value::collation::CollationRef;
use crate::value::{DataType, SortOrder};

/// One set function to compute per group.
#[derive(Debug, Clone)]
pub struct AggCall {
    /// The set function.
    pub func: AggregateRef,
    /// None for COUNT(*); otherwise evaluated against each row of the group.
    pub arg: Option<Expr>,
    /// Whether duplicate values are removed first [X3.135-1986 §5.8 GR1].
    pub distinct: bool,
    /// [ISO/IEC 9075-2:2023 §10.9 GR4] The condition of its `<filter
    /// clause>`, if written. A row it is not true of is not fed to it.
    pub filter: Option<Cond>,
    /// [ISO/IEC 9075-2:2023 §10.9 GR10] What an inverse distribution
    /// function picks of its values, which its grouping sorts.
    pub distribution: Option<Box<Distribution>>,
    /// The type of the result.
    pub result: DataType,
    /// The call as written, e.g. "COUNT(DISTINCT E.DEPT)". It names the
    /// column, and repeats of one call are found by it.
    pub label: String,
}

/// [ISO/IEC 9075-2:2023 §10.9 GR10] What an inverse distribution function
/// picks of its values, its argument sorted.
#[derive(Debug, Clone)]
pub struct Distribution {
    /// PERCENTILE_CONT, which interpolates, rather than PERCENTILE_DISC.
    pub continuous: bool,
    /// The direction of its `<sort specification>`; a null value is
    /// eliminated, so its null ordering places none.
    pub order: SortOrder,
    /// NVE, its `<inverse distribution function argument>`, over a row of
    /// the group. It is not aggregated \[SR14\], so it is alike for every
    /// row of the group.
    pub fraction: Expr,
}

impl AggCall {
    /// Its expressions, its argument, those of its filter, and its
    /// fraction.
    pub fn exprs(&self) -> Vec<&Expr> {
        let mut out: Vec<&Expr> = self.arg.iter().collect();
        if let Some(c) = &self.filter {
            c.for_each_expr(&mut |e| out.push(e));
        }
        out.extend(self.distribution.iter().map(|d| &d.fraction));
        out
    }

    /// Its expressions, as `exprs` gives them, each replaced by `f` of it.
    #[must_use]
    pub fn map_exprs(self, f: &mut dyn FnMut(Expr) -> Expr) -> AggCall {
        let distribution = self.distribution.map(|d| Box::new(Distribution { fraction: f(d.fraction.clone()), ..*d }));
        AggCall { arg: self.arg.map(&mut *f), filter: self.filter.map(|c| c.map_exprs(f)), distribution, ..self }
    }
}

/// \[DESIGN\] A logical plan node. Each node's inputs are logical plans too.
#[derive(Debug, Clone)]
pub enum LogicalPlan {
    /// A base table named in a `<from clause>`.
    Scan {
        /// The table.
        table: QualifiedName,
        /// Its columns' display names.
        names: Vec<String>,
        /// The columns the query uses, which a storage engine may use to price a scan.
        needed: Vec<usize>,
        /// \[DESIGN\] Whether each row it reads is followed by the row's id
        /// (`storage::located`), the last of `names` then naming it
        /// (`storage::ROW_ID`). A MERGE's target is read so, because a join
        /// reads its rows and the MERGE changes the ones it matched.
        located: bool,
    },
    /// [X3.135-1986 §5.21, §5.23] keep rows for which the condition is true.
    Filter {
        /// The condition.
        cond: Cond,
        /// The rows filtered.
        input: Box<LogicalPlan>,
    },
    /// [X3.135-1986 §5.20 GR2b] the extended Cartesian product.
    Product {
        /// The first operand. Its columns come first.
        left: Box<LogicalPlan>,
        /// The second operand.
        right: Box<LogicalPlan>,
    },
    /// [X3.135-1986 §5.22, §5.8] groups and set functions.
    Aggregate {
        /// The grouping columns of `input`.
        groups: Vec<usize>,
        /// \[EXTENSION\] What each groups by, if one is not the default
        /// collation. Rows are of a group by their sort keys, and the group
        /// shows its first row's values [ISO/IEC 9075:1992 §8.2 GR3c].
        collations: Vec<Option<CollationRef>>,
        /// The set functions computed per group.
        aggs: Vec<AggCall>,
        /// [ISO/IEC 9075-2:2023 §7.13 GR2a] The values of groups made before
        /// any row, one for each empty grouping set. Such a group exists even
        /// of no rows (`binder/grouping_sets.rs`).
        seeds: Vec<Row>,
        /// The rows grouped.
        input: Box<LogicalPlan>,
    },
    /// [X3.135-1986 §5.25 GR2] apply the select list.
    Project {
        /// One expression per output column.
        exprs: Vec<Expr>,
        /// The rows projected.
        input: Box<LogicalPlan>,
    },
    /// [X3.135-1986 §5.25 GR2] eliminate redundant duplicate rows.
    Distinct {
        /// The rows.
        input: Box<LogicalPlan>,
    },
    /// [ISO/IEC 9075:1992 §7.5 GR1c, GR2-GR5] An outer join. It gives the
    /// rows of the product of `left` and `right` for which `cond` is true,
    /// and those of the preserved operands that are in none of them, the
    /// other operand's columns null.
    OuterJoin {
        /// LEFT, RIGHT or FULL.
        kind: OuterJoin,
        /// The `<join condition>`, over the product's columns.
        cond: Cond,
        /// The first operand. Its columns come first.
        left: Box<LogicalPlan>,
        /// The second operand.
        right: Box<LogicalPlan>,
    },
    /// \[DESIGN\] A semi join, or an antijoin if `anti` (RULES.md D540).
    /// It gives each row of `left` once, in the order of `left`, if some
    /// row of `right` makes `cond` true. An antijoin gives it if none does.
    /// Its columns are the left's alone. Only the optimizer makes one. It
    /// makes one of EXISTS, NOT EXISTS and IN that are conjuncts of a WHERE
    /// (`optimizer/unnesting/semi.rs`), and of joins whose rows only a
    /// duplicate-blind grouping reads (`optimizer/reduced.rs`).
    SemiJoin {
        /// An antijoin, so a left row is kept if no right row matches it.
        anti: bool,
        /// The condition, over the left's columns then the right's.
        cond: Cond,
        /// The rows kept or not.
        left: Box<LogicalPlan>,
        /// The rows matched against.
        right: Box<LogicalPlan>,
    },
    /// [X3.135-1986 §8.3 GR2b; ISO/IEC 9075:1992 §7.10 GR1b] UNION,
    /// EXCEPT or INTERSECT \[ALL\], of operands of one degree and types.
    SetOp {
        /// The set operator.
        op: SetOp,
        /// ALL, which keeps duplicates.
        all: bool,
        /// How many leading columns rows are compared by, if not all. These
        /// are sort keys, and the rows' own values follow them (RULES.md D60).
        compared: Option<usize>,
        /// The first operand, which names the columns.
        left: Box<LogicalPlan>,
        /// The second operand.
        right: Box<LogicalPlan>,
    },
    /// \[EXTENSION\] [ISO/IEC 9075:1992 §21.1] A system table's rows, made
    /// as the statement runs (`system.rs`).
    System {
        /// The table, and whom its rows are made for.
        read: SystemRead,
        /// Its columns' display names.
        names: Vec<String>,
    },
    /// [ISO/IEC 9075:1992 §7.2] A `<table value constructor>`. It gives a
    /// row for each list of expressions, over no row.
    Values {
        /// The rows' expressions.
        rows: Vec<Vec<Expr>>,
        /// The type of each column [§7.2 GR2], as many as each row's degree.
        types: Vec<DataType>,
    },
    /// [X3.135-1986 §8.3 GR3b] ORDER BY.
    Sort {
        /// The sort keys, most significant first.
        keys: Vec<SortKey>,
        /// The rows sorted.
        input: Box<LogicalPlan>,
    },
    /// [ISO/IEC 9075-2:2023 §7.17 GR6, GR7] OFFSET and FETCH FIRST. It
    /// gives the rows of `input` that `limit` keeps, in their order.
    Limit {
        /// Its counts.
        limit: Limit,
        /// The rows limited.
        input: Box<LogicalPlan>,
    },
    /// [ISO/IEC 9075-2:2023 §7.17 GR2c ii] The rows of member `member` of
    /// a recursive stratum of a `<with list>`. They are those of the
    /// fixpoint of its members' queries.
    Recursive {
        /// Which member's rows, by its place among them.
        member: usize,
        /// The members' queries, and how their fixpoint is found.
        fixpoint: Fixpoint<LogicalPlan>,
        /// Its columns' display names.
        names: Vec<String>,
    },
    /// [ISO/IEC 9075-2:2023 §7.17 GR2c ii 2] A reference, in a query of a
    /// recursive stratum, to its member `member`. It reads the rows the
    /// iteration before gave that member, of the `Recursive` it is read in.
    WorkTable {
        /// Which member, by its place among them.
        member: usize,
        /// Its columns' display names.
        names: Vec<String>,
    },
    /// [ISO/IEC 9075-2:2023 §4.46.2, §15.21 GR5a] A transition table a
    /// triggered action reads. It holds the rows of the state change the
    /// action is invoked for, as given (`exec/transition.rs`).
    Transition {
        /// Its rows, as given.
        rows: TransitionRows,
        /// Its columns' display names.
        names: Vec<String>,
        /// [ISO/IEC 9075-2:2023 §4.26.5, §4.26.8] The table whose rows
        /// they are, of a transition table or a `<data change delta
        /// table>`. Its known functional dependencies are theirs. None of
        /// rows held of a view.
        subject: Option<QualifiedName>,
    },
    /// [ISO/IEC 9075-2:2023 §7.6 SR8] A `<collection derived table>`
    /// laterally over `input`. Each row of `input` is given with the
    /// elements of its collections side by side, one row for each ordinal
    /// up to the greatest cardinality. An element past a collection's
    /// cardinality is null.
    Unnest(Box<Unnest<LogicalPlan>>),
    /// \[DESIGN\] A mark join (`logical/mark.rs`, RULES.md D640). It gives
    /// each row of `left` with a column of whether a row of `right` matches
    /// it, true, false or unknown. Only the optimizer makes one, of a
    /// subquery of existence or a quantified comparison that a semi join
    /// cannot take (`optimizer/unnesting/marked.rs`).
    MarkJoin(Box<MarkJoin>),
    /// [ISO/IEC 9075-2:2023 §7.15] The window functions of one window
    /// partitioning and ordering over the rows of `input`.
    Window(Box<Window<LogicalPlan>>),
    /// [ISO/IEC 9075-2:2023 §7.7] A `<row pattern recognition clause>` over
    /// the rows of `input`.
    Recognize(Box<Recognize<LogicalPlan>>),
    /// [ISO/IEC 9075-2:2023 §7.6, §9.25] A `<PTF derived table>`. It gives
    /// the rows that the component procedures of a polymorphic table
    /// function make of its table arguments' rows.
    Polymorphic(Box<Polymorphic<LogicalPlan>>),
}

/// [ISO/IEC 9075:1992 §7.10] A set operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetOp {
    /// UNION, the rows of either.
    Union,
    /// EXCEPT, the rows of the first not in the second.
    Except,
    /// INTERSECT, the rows of both.
    Intersect,
}

/// [ISO/IEC 9075:1992 §7.5] Which operands of an outer join are preserved.
/// A preserved operand's rows that match no row are kept \[GR5\].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OuterJoin {
    /// LEFT preserves the first.
    Left,
    /// RIGHT preserves the second.
    Right,
    /// FULL preserves both. UNION JOIN is a FULL one on a condition never
    /// true.
    Full,
}

impl OuterJoin {
    /// Whether the first operand's rows are preserved.
    pub fn keeps_left(self) -> bool {
        matches!(self, OuterJoin::Left | OuterJoin::Full)
    }

    /// Whether the second operand's rows are preserved.
    pub fn keeps_right(self) -> bool {
        matches!(self, OuterJoin::Right | OuterJoin::Full)
    }
}

impl LogicalPlan {
    /// Its inputs, in order. A node has two, one or none, and a recursive
    /// stratum has its members' queries. No list is made.
    pub fn inputs(&self) -> impl Iterator<Item = &LogicalPlan> {
        let (first, second, rest): (Option<&LogicalPlan>, Option<&LogicalPlan>, &[LogicalPlan]) = match self {
            LogicalPlan::Scan { .. }
            | LogicalPlan::System { .. }
            | LogicalPlan::Values { .. }
            | LogicalPlan::WorkTable { .. }
            | LogicalPlan::Transition { .. } => (None, None, &[]),
            LogicalPlan::Product { left, right }
            | LogicalPlan::OuterJoin { left, right, .. }
            | LogicalPlan::SemiJoin { left, right, .. }
            | LogicalPlan::SetOp { left, right, .. } => (Some(left), Some(right), &[]),
            LogicalPlan::Filter { input, .. }
            | LogicalPlan::Aggregate { input, .. }
            | LogicalPlan::Project { input, .. }
            | LogicalPlan::Distinct { input }
            | LogicalPlan::Sort { input, .. }
            | LogicalPlan::Limit { input, .. } => (Some(input), None, &[]),
            LogicalPlan::Unnest(u) => (Some(&u.input), None, &[]),
            LogicalPlan::MarkJoin(m) => (Some(&m.left), Some(&m.right), &[]),
            LogicalPlan::Window(w) => (Some(&w.input), None, &[]),
            LogicalPlan::Recognize(r) => (Some(&r.input), None, &[]),
            LogicalPlan::Recursive { fixpoint, .. } => fixpoint.plans(),
            LogicalPlan::Polymorphic(p) => (None, None, &p.inputs),
        };
        first.into_iter().chain(second).chain(rest)
    }

    /// Display names for the columns of this node's output.
    pub fn names(&self) -> Vec<String> {
        match self {
            LogicalPlan::Scan { names, .. }
            | LogicalPlan::System { names, .. }
            | LogicalPlan::Recursive { names, .. }
            | LogicalPlan::WorkTable { names, .. }
            | LogicalPlan::Transition { names, .. } => names.clone(),
            LogicalPlan::Polymorphic(p) => p.names.clone(),
            LogicalPlan::Product { left, right } | LogicalPlan::OuterJoin { left, right, .. } => {
                let mut n = left.names();
                n.extend(right.names());
                n
            }
            LogicalPlan::Aggregate { groups, aggs, input, .. } => {
                let inner = input.names();
                let mut n: Vec<String> = groups.iter().map(|&g| column_name(&inner, g)).collect();
                n.extend(aggs.iter().map(|a| a.label.clone()));
                n
            }
            LogicalPlan::Project { exprs, input } => {
                let inner = input.names();
                exprs.iter().map(|e| render_expr(e, &inner)).collect()
            }
            LogicalPlan::SetOp { left, .. } | LogicalPlan::SemiJoin { left, .. } => left.names(),
            LogicalPlan::Unnest(u) => {
                let mut n = u.input.names();
                n.extend(u.names.iter().cloned());
                n
            }
            LogicalPlan::MarkJoin(m) => {
                let mut n = m.left.names();
                n.push(MARK_COLUMN.to_owned());
                n
            }
            LogicalPlan::Window(w) => {
                let mut n = w.input.names();
                n.extend(w.names());
                n
            }
            LogicalPlan::Recognize(r) => r.names(&r.input.names()),
            LogicalPlan::Values { types, .. } => (0..types.len()).map(|i| column_name(&[], i)).collect(),
            LogicalPlan::Filter { input, .. }
            | LogicalPlan::Distinct { input }
            | LogicalPlan::Sort { input, .. }
            | LogicalPlan::Limit { input, .. } => input.names(),
        }
    }

    /// Every base table this plan reads, its subqueries' among them.
    pub fn tables(&self) -> Vec<QualifiedName> {
        let mut out = Vec::new();
        self.collect_tables(&mut out);
        out
    }

    /// \[DESIGN\] The columns this plan reads of each base table it reads,
    /// one bit a column as `txn::escrow::bit` gives (RULES.md D452). A
    /// table a GRAPH_TABLE reads whole as an element table has every bit.
    pub fn columns_read(&self) -> Vec<(QualifiedName, u64)> {
        let mut out = Vec::new();
        self.collect_columns(&mut out);
        out
    }

    fn collect_columns(&self, out: &mut Vec<(QualifiedName, u64)>) {
        let mut add = |table: &QualifiedName, mask: u64| match out.iter_mut().find(|(t, _)| t == table) {
            Some((_, m)) => *m |= mask,
            None => out.push((table.clone(), mask)),
        };
        if let LogicalPlan::Scan { table, needed, .. } = self {
            add(table, needed.iter().fold(0, |m, &c| m | crate::txn::escrow::bit(c)));
        }
        if let LogicalPlan::Unnest(u) = self
            && let Some(g) = &u.graph
        {
            let mut read = Vec::new();
            g.tables.iter().for_each(|t| t.collect_tables(&mut read));
            for t in &read {
                add(t, u64::MAX);
            }
        }
        for input in self.inputs() {
            input.collect_columns(out);
        }
        for s in self.subqueries_of(true) {
            s.plan.collect_columns(out);
        }
    }

    fn collect_tables(&self, out: &mut Vec<QualifiedName>) {
        if let LogicalPlan::Scan { table, .. } = self
            && !out.contains(table)
        {
            out.push(table.clone());
        }
        for input in self.inputs() {
            input.collect_tables(out);
        }
        // A subquery's tables are read too, and an invoked function's.
        for s in self.subqueries_of(true) {
            s.plan.collect_tables(out);
        }
        // A GRAPH_TABLE's element tables, or the plans of those held.
        if let LogicalPlan::Unnest(u) = self
            && let Some(g) = &u.graph
        {
            g.tables.iter().for_each(|t| t.collect_tables(out));
        }
    }

    /// The number of columns of this node's output.
    pub fn width(&self) -> usize {
        // Counted, not named. Naming renders each projected expression, and
        // the planner asks a width at every node it estimates.
        match self {
            LogicalPlan::Scan { names, .. }
            | LogicalPlan::System { names, .. }
            | LogicalPlan::Recursive { names, .. }
            | LogicalPlan::WorkTable { names, .. }
            | LogicalPlan::Transition { names, .. } => names.len(),
            LogicalPlan::Polymorphic(p) => p.names.len(),
            LogicalPlan::Product { left, right } | LogicalPlan::OuterJoin { left, right, .. } => left.width().saturating_add(right.width()),
            LogicalPlan::Aggregate { groups, aggs, .. } => groups.len().saturating_add(aggs.len()),
            LogicalPlan::Project { exprs, .. } => exprs.len(),
            LogicalPlan::SetOp { left, .. } | LogicalPlan::SemiJoin { left, .. } => left.width(),
            LogicalPlan::Unnest(u) => u.input.width().saturating_add(u.names.len()),
            LogicalPlan::MarkJoin(m) => m.left.width().saturating_add(1),
            LogicalPlan::Window(w) => w.input.width().saturating_add(w.calls.len()),
            LogicalPlan::Recognize(_) => self.names().len(),
            LogicalPlan::Values { types, .. } => types.len(),
            LogicalPlan::Filter { input, .. }
            | LogicalPlan::Distinct { input }
            | LogicalPlan::Sort { input, .. }
            | LogicalPlan::Limit { input, .. } => input.width(),
        }
    }

    /// Rebuild this node with each input replaced by `f(input)`.
    ///
    /// \[DESIGN\] Each input is replaced where it is, and the node is never
    /// taken apart. So the frame a walk of the plan recurs through holds a
    /// reference, not every variant's fields, and a statement nested to
    /// `MAX_NESTING_DEPTH` is planned within half the default stack
    /// (RULES.md R-CF-6).
    #[must_use]
    pub fn map_inputs(mut self, mut f: impl FnMut(LogicalPlan) -> LogicalPlan) -> LogicalPlan {
        self.for_each_input_mut(&mut |input| {
            // An empty VALUES holds the place while `f` runs. It allocates
            // nothing.
            let taken = std::mem::replace(input, LogicalPlan::Values { rows: Vec::new(), types: Vec::new() });
            *input = f(taken);
        });
        self
    }

    /// Calls `f` with each of its inputs, in order, each to be changed in
    /// place.
    pub fn for_each_input_mut(&mut self, f: &mut dyn FnMut(&mut LogicalPlan)) {
        match self {
            LogicalPlan::Scan { .. }
            | LogicalPlan::System { .. }
            | LogicalPlan::Values { .. }
            | LogicalPlan::WorkTable { .. }
            | LogicalPlan::Transition { .. } => {}
            LogicalPlan::Recursive { fixpoint, .. } => fixpoint.for_each_mut(f),
            LogicalPlan::Polymorphic(p) => p.inputs.iter_mut().for_each(f),
            LogicalPlan::Product { left, right }
            | LogicalPlan::OuterJoin { left, right, .. }
            | LogicalPlan::SemiJoin { left, right, .. }
            | LogicalPlan::SetOp { left, right, .. } => {
                f(left);
                f(right);
            }
            LogicalPlan::Filter { input, .. }
            | LogicalPlan::Aggregate { input, .. }
            | LogicalPlan::Project { input, .. }
            | LogicalPlan::Distinct { input }
            | LogicalPlan::Sort { input, .. }
            | LogicalPlan::Limit { input, .. } => f(input),
            LogicalPlan::Unnest(u) => f(&mut u.input),
            LogicalPlan::MarkJoin(m) => {
                f(&mut m.left);
                f(&mut m.right);
            }
            LogicalPlan::Window(w) => f(&mut w.input),
            LogicalPlan::Recognize(r) => f(&mut r.input),
        }
    }
}
