//! \[DESIGN\] Join ordering (RULES.md D35). The operands of a product are
//! joined in the order estimated to be cheapest, not necessarily the order
//! of the FROM clause.
//!
//! A chain of products and the filters over them is taken apart into its
//! operands (relations) and the conjuncts of its conditions, then built
//! again left-deep in a new order, each conjunct over the first product
//! that has all its columns, under a projection that puts the columns back
//! in the FROM clause's order. The product's rows are the same. Only their
//! order differs, which no ORDER BY asked for. A conjunct is evaluated on
//! rows of the product it belongs to either way, but on fewer of them, so
//! no condition of the chain may raise an error (RULES.md D15). One that
//! can, reading one operand's columns alone, is moved onto that operand,
//! over a guard, before (`optimizer::PushRaisingFilterIntoProduct`). Such
//! an operand is one relation, evaluated whole wherever it is placed.
//!
//! An order is built from each relation in turn. The relation joined next
//! is the one that costs least and yields fewest rows, by a hash join or
//! by probes of an index of its table (`physical/indexed.rs`). The
//! cheapest of these orders is taken if it is estimated cheaper than the
//! FROM clause's by the gain PLANNER.REORDER_GAIN gives
//! (`CostModel::reorder_gain`). The relation of the first key of the order
//! asked for stays first.

use super::PhysicalPlanner;
use super::cost::HASH_ROW;
use super::indexed::KeyProbe;
use crate::logical::{Cond, Expr, LogicalPlan, SortKey, and_all, cond_columns, map_cond_columns, split_and};
use crate::optimizer::is_guarded;
use crate::value::CompOp;

/// One operand of the chain, a plan that is not a product.
struct Relation<'p> {
    plan: &'p LogicalPlan,
    /// Its first column in the chain's columns, and how many it has.
    start: usize,
    width: usize,
    /// Its estimated rows (`physical/cardinality.rs`).
    rows: f64,
    /// Of its columns, by the chain's places, those an equality of the
    /// chain's reads, and their distinct values.
    distinct: Vec<(usize, f64)>,
    /// The probes an index of its table answers, each by its columns, by
    /// the chain's places, and its cost (`indexed/keyed.rs`, RULES.md D1297).
    probes: Vec<KeyProbe>,
}

impl Relation<'_> {
    fn has(&self, column: usize) -> bool {
        (self.start..self.start.saturating_add(self.width)).contains(&column)
    }

    /// The distinct values of the chain's column `column`, if an
    /// equality of the chain reads it.
    fn distinct(&self, column: usize) -> Option<f64> {
        self.distinct.iter().find(|(c, _)| *c == column).map(|(_, d)| *d)
    }
}

/// A conjunct of the chain's conditions, over the chain's columns, the
/// relations whose columns it uses, and the fraction of pairs it is taken
/// to keep if it is no equality of their columns.
struct Conjunct {
    cond: Cond,
    uses: Vec<usize>,
    guess: f64,
}

impl PhysicalPlanner<'_> {
    /// `plan`, a chain of products and filters over them, rebuilt in a
    /// cheaper order, if there is one; `want` is the order asked of it.
    pub(super) fn join_order(&self, plan: &LogicalPlan, want: &[SortKey]) -> Option<LogicalPlan> {
        if !is_chain(plan) {
            return None;
        }
        let (mut relations, mut conds) = (Vec::new(), Vec::new());
        self.take_apart(plan, 0, &mut relations, &mut conds);
        if conds.iter().any(Cond::can_raise) {
            return None;
        }
        self.keyed(&mut relations, &conds);
        let model = self.weights();
        let conjuncts: Vec<Conjunct> = conds
            .into_iter()
            .map(|cond| {
                let mut columns = Vec::new();
                cond_columns(&cond, &mut columns);
                let uses = relations.iter().enumerate().filter(|(_, r)| columns.iter().any(|&c| r.has(c))).map(|(n, _)| n).collect();
                Conjunct { cond, uses, guess: model.range_selectivity }
            })
            .collect();
        let first = want.first().and_then(|k| relations.iter().position(|r| r.has(k.column)));
        let from: Vec<usize> = (0..relations.len()).collect();
        let best = best_order(&relations, &conjuncts, first)?;
        if cost(&best, &relations, &conjuncts) < model.reorder_gain * cost(&from, &relations, &conjuncts) {
            rebuild(&best, &relations, conjuncts)
        } else {
            None
        }
    }

    /// Adds the relations of the chain `plan`, whose columns begin at
    /// `start`, to `relations`, each with its estimated rows, and its
    /// conditions' conjuncts, over the chain's columns, to `conds`.
    fn take_apart<'p>(&self, plan: &'p LogicalPlan, start: usize, relations: &mut Vec<Relation<'p>>, conds: &mut Vec<Cond>) {
        if let LogicalPlan::Product { left, right } = plan {
            self.take_apart(left, start, relations, conds);
            return self.take_apart(right, start.saturating_add(left.width()), relations, conds);
        }
        if let LogicalPlan::Filter { cond, input } = plan
            && is_chain(input)
            && !is_guarded(plan)
        {
            split_and(map_cond_columns(cond.clone(), &|c| c.saturating_add(start)), conds);
            return self.take_apart(input, start, relations, conds);
        }
        let rows = self.card(plan).rows;
        relations.push(Relation { plan, start, width: plan.width(), rows, distinct: Vec::new(), probes: Vec::new() });
    }

    /// Of each relation, the distinct values of its columns the equalities
    /// of `conds` read, and the probes of those an index answers. No other
    /// column is joined by, so no other is probed.
    fn keyed(&self, relations: &mut [Relation<'_>], conds: &[Cond]) {
        let mut keys: Vec<usize> = conds.iter().filter_map(equated).flat_map(|(a, b)| [a, b]).collect();
        keys.sort_unstable();
        keys.dedup();
        for r in relations.iter_mut() {
            let (plan, start) = (r.plan, r.start);
            let own: Vec<(usize, usize)> = keys.iter().filter(|&&c| r.has(c)).map(|&c| (c, c.saturating_sub(start))).collect();
            for &(c, at) in &own {
                r.distinct.push((c, self.estimating(|e| e.distinct(plan, at))));
            }
            r.probes = self.key_probes(plan, &own);
        }
    }
}

/// The columns of an equality of two columns.
fn equated(c: &Cond) -> Option<(usize, usize)> {
    let Cond::Compare(Expr::Column(a), CompOp::Eq, Expr::Column(b)) = c else { return None };
    Some((*a, *b))
}

/// Whether `plan` is a product, or a filter over a chain. A filter whose
/// conjuncts that can raise an error are over a guard
/// (`optimizer::is_guarded`) is not, as it is one relation.
fn is_chain(plan: &LogicalPlan) -> bool {
    if let LogicalPlan::Filter { input, .. } = plan {
        return !is_guarded(plan) && is_chain(input);
    }
    matches!(plan, LogicalPlan::Product { .. })
}

/// The cheapest of the orders that start from each relation in turn, or
/// from `first` alone if given, and join next the relation costing least.
fn best_order(relations: &[Relation<'_>], conjuncts: &[Conjunct], first: Option<usize>) -> Option<Vec<usize>> {
    let starts: Vec<usize> = first.map_or_else(|| (0..relations.len()).collect(), |f| vec![f]);
    starts
        .into_iter()
        .map(|start| {
            let mut order = vec![start];
            while order.len() < relations.len() {
                let next = (0..relations.len())
                    .filter(|r| !order.contains(r))
                    .min_by(|&a, &b| step(&order, a, relations, conjuncts).total_cmp(&step(&order, b, relations, conjuncts)));
                order.extend(next);
            }
            order
        })
        .min_by(|a, b| cost(a, relations, conjuncts).total_cmp(&cost(b, relations, conjuncts)))
}

/// The estimated cost of joining in `order`. It is the first relation's
/// read, a row each, then each join's cost and the rows it yields.
fn cost(order: &[usize], relations: &[Relation<'_>], conjuncts: &[Conjunct]) -> f64 {
    let first = order.first().and_then(|&r| relations.get(r)).map_or(0.0_f64, |r| r.rows);
    first
        + (1..order.len())
            .map(|n| step(order.get(..n).unwrap_or_default(), order.get(n).copied().unwrap_or_default(), relations, conjuncts))
            .sum::<f64>()
}

/// The estimated cost of joining relation `next` to the product of
/// `placed`, and the rows that yields. If a conjunct equates a column of
/// each, a hash join reads `next` and hashes each row of either side
/// (`HASH_ROW`), or each row of the product probes an index of `next`'s,
/// if that costs less. Otherwise a nested loop pairs every row.
fn step(placed: &[usize], next: usize, relations: &[Relation<'_>], conjuncts: &[Conjunct]) -> f64 {
    let rows = |order: &[usize]| order.iter().filter_map(|&r| relations.get(r)).map(|r| r.rows).product::<f64>();
    let inner = relations.get(next).map_or(0.0_f64, |r| r.rows);
    let outer = rows(placed) * joined_fraction(placed, relations, conjuncts);
    let mut fraction = 1.0_f64;
    let (mut hashed, mut by) = (false, Vec::new());
    for c in conjuncts.iter().filter(|c| c.uses.contains(&next) && c.uses.iter().all(|u| *u == next || placed.contains(u))) {
        if c.uses.len() < 2 {
            continue;
        }
        let equality = equality_fraction(&c.cond, relations);
        hashed |= equality.is_some();
        fraction *= equality.unwrap_or(c.guess);
        by.extend(probed_column(&c.cond, relations.get(next)));
    }
    let probe = relations.get(next).map_or(f64::INFINITY, |r| probe_cost(&by, r));
    let yields = outer * inner * fraction;
    let join = if hashed { (inner + HASH_ROW * (outer + inner)).min(outer * probe) } else { outer * inner };
    join + yields
}

/// Of the columns `c` equates, if it is an equality of two, the one of
/// `next`.
fn probed_column(c: &Cond, next: Option<&Relation<'_>>) -> Option<usize> {
    let (Cond::Compare(Expr::Column(a), CompOp::Eq, Expr::Column(b)), Some(next)) = (c, next) else { return None };
    [*a, *b].into_iter().find(|&column| next.has(column))
}

/// \[DESIGN\] (RULES.md D1297) The cost of a probe of an index of `next`'s
/// table by its columns `by` the join equates. It is the cheapest of its
/// probes whose columns are all among them, or infinite if none is.
fn probe_cost(by: &[usize], next: &Relation<'_>) -> f64 {
    let fits = |(columns, _): &&KeyProbe| columns.iter().all(|c| by.contains(c));
    next.probes.iter().filter(fits).map(|(_, cost)| *cost).fold(f64::INFINITY, f64::min)
}

/// The fraction of the product of `placed` that its conjuncts keep.
fn joined_fraction(placed: &[usize], relations: &[Relation<'_>], conjuncts: &[Conjunct]) -> f64 {
    conjuncts
        .iter()
        .filter(|c| c.uses.len() > 1 && c.uses.iter().all(|u| placed.contains(u)))
        .map(|c| equality_fraction(&c.cond, relations).unwrap_or(c.guess))
        .product()
}

/// For an equality of two columns of different relations, the fraction of
/// pairs it keeps. That is one in as many as the more distinct of its
/// columns has values, each taken to be a key of its relation if not known.
fn equality_fraction(c: &Cond, relations: &[Relation<'_>]) -> Option<f64> {
    let Cond::Compare(Expr::Column(a), CompOp::Eq, Expr::Column(b)) = c else { return None };
    let of = |column: usize| relations.iter().find(|r| r.has(column));
    let (ra, rb) = (of(*a)?, of(*b)?);
    if ra.start == rb.start {
        return None;
    }
    let distinct = ra.distinct(*a).unwrap_or(ra.rows).max(rb.distinct(*b).unwrap_or(rb.rows)).max(1.0_f64);
    Some(1.0_f64 / distinct)
}

/// The chain's relations joined left-deep in `order`, each conjunct over
/// the first product that has its columns (a relation's own over it), under
/// a projection putting the columns back in their order.
fn rebuild(order: &[usize], relations: &[Relation<'_>], conjuncts: Vec<Conjunct>) -> Option<LogicalPlan> {
    // Where each relation's columns begin in the new order.
    let mut starts = vec![0; relations.len()];
    let mut width = 0_usize;
    for &r in order {
        *starts.get_mut(r)? = width;
        width = width.saturating_add(relations.get(r)?.width);
    }
    let moved =
        |c: usize| relations.iter().zip(&starts).find(|(r, _)| r.has(c)).map_or(c, |(r, s)| c.saturating_sub(r.start).saturating_add(*s));
    // The conjuncts placed at each join, by the position of the last
    // relation they use; those of no relation over the whole.
    let mut placed: Vec<Vec<Cond>> = vec![Vec::new(); order.len().saturating_add(1)];
    for c in conjuncts {
        let last = c.uses.iter().filter_map(|u| order.iter().position(|o| o == u)).max().unwrap_or(order.len());
        placed.get_mut(last)?.push(map_cond_columns(c.cond, &moved));
    }
    let (&first, rest) = order.split_first()?;
    let mut plan = filtered(relations.get(first)?.plan.clone(), placed.first_mut().map(std::mem::take).unwrap_or_default());
    for (n, &r) in rest.iter().enumerate() {
        let product = LogicalPlan::Product { left: Box::new(plan), right: Box::new(relations.get(r)?.plan.clone()) };
        plan = filtered(product, placed.get_mut(n.saturating_add(1)).map(std::mem::take).unwrap_or_default());
    }
    let plan = filtered(plan, placed.pop().unwrap_or_default());
    let exprs = (0..width).map(|c| Expr::Column(moved(c))).collect();
    Some(LogicalPlan::Project { exprs, input: Box::new(plan) })
}

/// `plan` under a filter of `conds`, if any.
fn filtered(plan: LogicalPlan, conds: Vec<Cond>) -> LogicalPlan {
    match and_all(conds) {
        Some(cond) => LogicalPlan::Filter { cond, input: Box::new(plan) },
        None => plan,
    }
}
