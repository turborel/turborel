//! \[DESIGN\] The rule of each node (RULES.md D370). Every one gives at
//! least one row when its input has one.
//!
//! * A scan gives its table's live rows, and a list of rows how many.
//! * A filter gives its input's rows times its conjuncts' selectivities,
//!   each over the base table its columns come from
//!   (`cardinality/lineage.rs`). An equality of two relations' columns goes
//!   by classes, and a filter over a product is the join it is
//!   (`cardinality/joins.rs`). It gives at most the bound of its equalities
//!   to one value (`cardinality/bounds.rs`).
//! * An operand moved over a guard (`optimizer::is_guarded`) gives the join
//!   of it and the guard's one row, so its own rows times its own
//!   conjuncts'. The guard's EXISTS keeps that row or makes none of the
//!   statement's, and no conjunct relates the two, so nothing takes a third
//!   of them.
//! * A product gives the product. An outer join gives the inner join's
//!   rows, at least each preserved operand's. A semi join and an antijoin
//!   give the share of the left's rows `cardinality/semi.rs` gives.
//! * A grouping and DISTINCT give their groups (`cardinality/groups.rs`).
//! * UNION ALL gives the sum and UNION the groups of the sum. INTERSECT
//!   gives at most the smaller operand, and EXCEPT at most the left.
//! * A limit gives its input's past its offset, at most its count.
//! * A projection, a sort, a window and a pattern recognition give their
//!   input's. An UNNEST gives its input's times the most elements of its
//!   collections, if each is a constant or a slot whose value the
//!   estimator is given (RULES.md D777), or a lateral's of one row (D779).
//!   Else it gives its input's times `UNNEST_FANOUT`.
//! * What has no count takes the defaults of `cardinality.rs`.

use super::joins::{columns_of, is_chain};
use super::lineage::{Computed, Over, computed_of, one_table, origin};
use super::{Card, Estimates, FUNCTION_ROWS, MAX_ESTIMATE_DEPTH, RECURSIVE_ROWS, UNKNOWN_ROWS, UNNEST_FANOUT, at_least_one};
use crate::functions::{ARRAY, MULTISET};
use crate::logical::{Cond, Expr, Limit, LogicalPlan, OuterJoin, SetOp, map_cond_columns, split_and};
use crate::physical::estimate::{Known, selectivity};
use crate::storage::cost_of;
use crate::value::Value;

impl Estimates<'_> {
    /// The card of `plan`, `depth` levels below the node first asked, as
    /// kept this asking or found now and kept.
    pub(super) fn card_at(&self, plan: &LogicalPlan, depth: usize) -> Card {
        if depth > MAX_ESTIMATE_DEPTH {
            return Card::guess(UNKNOWN_ROWS);
        }
        let at = std::ptr::from_ref(plan).addr();
        if let Some(card) = self.kept_card(at) {
            return card;
        }
        // [EXTENSION] the rows given in its place, if any are (RULES.md D377).
        let card = self.injected(plan).unwrap_or_else(|| self.found(plan, depth));
        self.keep_card(at, card);
        card
    }

    /// The card of `plan` by its node's rule.
    fn found(&self, plan: &LogicalPlan, depth: usize) -> Card {
        let next = depth.saturating_add(1);
        match plan {
            LogicalPlan::Scan { table, .. } => self.table_rows(table).map_or(Card::guess(UNKNOWN_ROWS), Card::exact),
            LogicalPlan::Filter { cond, input } => self.filter_at((cond, input), next),
            LogicalPlan::Product { .. } => self.chain(None, plan, depth),
            LogicalPlan::OuterJoin { kind, cond, left, right } => self.outer_at((*kind, cond), (left, right), next),
            LogicalPlan::SemiJoin { anti, cond, left, right } => self.semi_at((*anti, cond), (left, right), next),
            LogicalPlan::MarkJoin(m) => self.mark_at(m, next),
            LogicalPlan::Aggregate { groups, seeds, input, .. } => self.grouped(groups, seeds.len(), input, next),
            LogicalPlan::Distinct { input } => self.distinct_at(input, next),
            LogicalPlan::SetOp { op, all, left, right, .. } => self.combined((*op, *all), (left, right), next),
            LogicalPlan::Limit { limit, input } => limited(limit, self.card_at(input, next)),
            LogicalPlan::Project { input, .. } | LogicalPlan::Sort { input, .. } => self.card_at(input, next),
            LogicalPlan::Window(w) => self.card_at(&w.input, next),
            LogicalPlan::Recognize(r) => self.card_at(&r.input, next),
            LogicalPlan::Values { rows, .. } => Card::exact(cost_of(rows.len())),
            LogicalPlan::Unnest(u) => self.unnested((&u.collections, u.json.is_some() || u.graph.is_some()), self.card_at(&u.input, next)),
            LogicalPlan::Recursive { .. } | LogicalPlan::WorkTable { .. } => Card::guess(RECURSIVE_ROWS),
            LogicalPlan::Polymorphic(..) => Card::guess(FUNCTION_ROWS),
            LogicalPlan::System { .. } | LogicalPlan::Transition { .. } => Card::guess(UNKNOWN_ROWS),
        }
    }

    /// The card of a filter of `cond` over `input`.
    pub(in crate::physical) fn filter_card(&self, cond: &Cond, input: &LogicalPlan) -> Card {
        self.asked(|| self.filter_at((cond, input), 1))
    }

    /// The card of the filter of `cond` over `input`. Over a chain it is the
    /// join's, a guarded operand's among them. Else it is its input's kept
    /// by each conjunct.
    fn filter_at(&self, (cond, input): (&Cond, &LogicalPlan), depth: usize) -> Card {
        if is_chain(input) {
            return self.chain(Some(cond), input, depth);
        }
        self.card_at(input, depth).kept(self.selectivity(cond, Over::One(input))).bounded(self.filter_upper(cond, input))
    }

    /// The card of DISTINCT of `input`, the groups of all its columns.
    pub(in crate::physical) fn distinct_card(&self, input: &LogicalPlan) -> Card {
        self.asked(|| self.distinct_at(input, 1))
    }

    /// See `distinct_card`.
    fn distinct_at(&self, input: &LogicalPlan, depth: usize) -> Card {
        let all: Vec<usize> = (0..input.width()).collect();
        self.grouped(&all, 0, input, depth)
    }

    /// The fraction of the rows `cond` keeps, over `over`'s columns, the
    /// conjuncts of each table together (`cardinality/tables.rs`).
    pub(super) fn selectivity(&self, cond: &Cond, over: Over<'_>) -> f64 {
        let mut conjuncts = Vec::new();
        split_and(self.valued(cond).into_owned(), &mut conjuncts);
        self.conjunction(&conjuncts, over)
    }

    /// The fraction of the rows the conjunct `c`, over `over`'s columns,
    /// keeps. It is found by the statistics of the one table its columns come
    /// from, if one. Of an equality of two relations' columns it is found by
    /// their distinct values, else by the defaults.
    pub(super) fn share(&self, c: &Cond, over: Over<'_>) -> f64 {
        let columns = columns_of(c);
        if !columns.is_empty()
            && let Some((table, places)) = one_table(over, &columns)
        {
            let stats = self.statistics(table);
            let local = map_cond_columns(c.clone(), &|col| places.iter().find(|&&(at, _)| at == col).map_or(col, |&(_, place)| place));
            return selectivity(&local, Known { stats: stats.as_deref(), cost: self.cost() });
        }
        let default = || selectivity(c, Known { stats: None, cost: self.cost() });
        self.equality_share(over, c).or_else(|| self.set_function_share(c, over)).unwrap_or_else(default)
    }

    /// The distinct values of `plan`'s column `column`. They are as its
    /// table's statistics count them, else its table's rows, as if a key.
    /// Of a column of no table they are `plan`'s rows.
    pub(in crate::physical) fn distinct(&self, plan: &LogicalPlan, column: usize) -> f64 {
        let Some(found) = origin(plan, column) else { return self.rows(plan).max(1.0_f64) };
        let counted = self.statistics(found.table).and_then(|s| s.distinct(found.column));
        counted.or_else(|| self.table_rows(found.table)).unwrap_or(UNKNOWN_ROWS)
    }

    /// \[DESIGN\] (RULES.md D1082, D1279) The distinct values a grouping
    /// counts of `plan`'s column `column`. They are as `distinct` gives
    /// them, but of a deterministic expression no more than the
    /// combinations of the columns it is computed of (`read_distinct`),
    /// nor than its table's sample shows of it, where it shows any
    /// (`cardinality/shown.rs`), `depth` expressions deep. Past
    /// `MAX_ESTIMATE_DEPTH` they are `plan`'s rows.
    pub(super) fn grouped_distinct(&self, plan: &LogicalPlan, column: usize, depth: usize) -> f64 {
        let whole = self.distinct(plan, column);
        let Some(computed) = computed_of(plan, column).filter(|_| depth < MAX_ESTIMATE_DEPTH) else { return whole };
        let read = self.read_distinct(&computed, whole, depth);
        self.shown_distinct(&computed, whole).map_or(read, |shown| read.min(shown))
    }

    /// \[DESIGN\] (RULES.md D1082) The combinations of the columns
    /// `computed` reads, each counted as a grouping counts it, one level
    /// below `depth`, at most `whole`, its plan's rows.
    pub(super) fn read_distinct(&self, computed: &Computed<'_>, whole: f64, depth: usize) -> f64 {
        let of = |&c: &usize| self.grouped_distinct(computed.input, c, depth.saturating_add(1)).max(1.0_f64);
        computed.read.iter().map(of).product::<f64>().min(whole)
    }

    /// The card of an outer join of `kind` on `cond` of `left` and `right`.
    pub(in crate::physical) fn outer_card(&self, (kind, cond): (OuterJoin, &Cond), (left, right): (&LogicalPlan, &LogicalPlan)) -> Card {
        self.asked(|| self.outer_at((kind, cond), (left, right), 1))
    }

    /// See `outer_card`. It is the inner join's rows, at least each
    /// preserved operand's.
    fn outer_at(&self, (kind, cond): (OuterJoin, &Cond), (left, right): (&LogicalPlan, &LogicalPlan), depth: usize) -> Card {
        let (l, r) = (self.card_at(left, depth), self.card_at(right, depth));
        let product = l.rows * r.rows;
        let mut rows = at_least_one(product * self.selectivity(cond, Over::Pair(left, right)), product);
        if kind.keeps_left() {
            rows = rows.max(l.rows);
        }
        if kind.keeps_right() {
            rows = rows.max(r.rows);
        }
        Card { rows, upper: l.upper * r.upper + l.upper + r.upper }
    }

    /// The card of the set operation `op`, ALL if `all`, of `left` and
    /// `right`.
    fn combined(&self, (op, all): (SetOp, bool), (left, right): (&LogicalPlan, &LogicalPlan), depth: usize) -> Card {
        let (l, r) = (self.card_at(left, depth), self.card_at(right, depth));
        let distinct = |plan: &LogicalPlan, card: Card| {
            if all {
                return card.rows;
            }
            let columns: Vec<usize> = (0..plan.width()).collect();
            self.groups(plan, &columns, card.rows)
        };
        match op {
            SetOp::Union => {
                let sum = l.rows + r.rows;
                let rows = if all { sum } else { super::groups::cardenas(distinct(left, l) + distinct(right, r), sum) };
                Card { rows, upper: l.upper + r.upper }
            }
            SetOp::Intersect => {
                let rows = at_least_one(distinct(left, l).min(distinct(right, r)), l.rows.min(r.rows));
                Card { rows, upper: l.upper.min(r.upper) }
            }
            SetOp::Except => Card { rows: distinct(left, l), upper: l.upper },
        }
    }

    /// The card of `limit` over `input`.
    pub(in crate::physical) fn limit_card(&self, limit: &Limit, input: &LogicalPlan) -> Card {
        limited(limit, self.card(input))
    }
}

/// The card of `limit` over an input of `input`, its rows past the offset,
/// at most its count, where each is a constant row count.
fn limited(limit: &Limit, input: Card) -> Card {
    let passed = match &limit.offset {
        Some(Expr::Const(Value::Exact(d))) => (d.scale == 0).then(|| usize::try_from(d.units).ok()).flatten().map_or(0.0_f64, cost_of),
        Some(_) | None => 0.0_f64,
    };
    let left = (input.rows - passed).max(0.0_f64);
    match limit.most() {
        Some(most) => Card { rows: left.min(cost_of(most)), upper: input.upper.min(cost_of(most)) },
        None => Card { rows: left, upper: input.upper },
    }
}

impl Estimates<'_> {
    /// The card of an UNNEST of `collections` over rows of card `input`. Of
    /// collections each a constant, or a slot whose value is given, as a host
    /// array is, it is each input row times the elements of the longest of
    /// them, a null one none [ISO/IEC 9075-2:2023 §7.6 SR8f, SR8h], and at
    /// least one (RULES.md D777). Else, or of a JSON table or GRAPH_TABLE,
    /// which `special` says it is, it is the rows times `UNNEST_FANOUT`.
    fn unnested(&self, (collections, special): (&[Expr], bool), input: Card) -> Card {
        let elements: Option<Vec<usize>> = collections.iter().map(|e| self.elements(e)).collect();
        let elements = elements.filter(|_| !special);
        match elements.and_then(|each| each.into_iter().max()) {
            Some(most) => {
                let each = cost_of(most).max(1.0_f64);
                Card { rows: input.rows * each, upper: input.upper * each }
            }
            None => Card::guess(input.rows * UNNEST_FANOUT),
        }
    }

    /// The elements of the collection `e`, if a constant array or
    /// multiset, a slot whose value the estimator is given, a constructor
    /// by enumeration, of as many as its values [ISO/IEC 9075-2:2023 §6.49
    /// GR2, §6.52 GR2], or a CAST of one. It is one of a subquery gathering
    /// one row at most, as a lateral derived table's of MIN is (D779).
    fn elements(&self, e: &Expr) -> Option<usize> {
        let value = match e {
            Expr::Const(v) => v,
            Expr::Dynamic(slot) => self.values?.get(slot.index)?,
            Expr::Cast(inner, _) => return self.elements(inner),
            Expr::Subquery(s, _) => return gathered_once(&s.plan).then_some(1),
            Expr::Call(f, args) => return [ARRAY, MULTISET].contains(&f.0.name()).then_some(args.len()),
            Expr::Column(_)
            | Expr::Neg(_)
            | Expr::Arith(..)
            | Expr::Outer(..)
            | Expr::Case(..)
            | Expr::Domain(..)
            | Expr::SortKey(..)
            | Expr::Truth(_)
            | Expr::NextValue(_)
            | Expr::Invoked(_)
            | Expr::Warned(..) => return None,
        };
        if let Value::Array(each) | Value::Multiset(each) = value {
            return Some(each.len());
        }
        value.is_null().then_some(0)
    }
}

/// Whether `plan` gathers the rows of an input of one row at most into one
/// collection, as a lateral derived table's of an ungrouped set function
/// does (RULES.md D778, D779), so the collection has one element at most.
fn gathered_once(plan: &LogicalPlan) -> bool {
    let LogicalPlan::Aggregate { groups, aggs, input, .. } = plan else { return false };
    let [a] = aggs.as_slice() else { return false };
    groups.is_empty() && a.func.0.gathers() && input.one_row_at_most()
}
