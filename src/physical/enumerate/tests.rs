//! Unit tests of join enumeration on synthetic graphs. They cover the
//! pairs DPccp enumerates, the connected subgraphs it counts, the conflict rules'
//! effect, the estimates of classes, and the adaptive switch (RULES.md
//! R-TEST-1, R-TEST-8).

use super::bits::{Set, bit, through};
use super::conflicts::{Kind, Shape};
use super::graph::Graph;
use super::model::{Conj, Model, Order, Pred, Rel};
use super::space::{Method, Space, Tree};
use super::{Algorithm, adaptive};
use crate::physical::CostModel;
use crate::physical::cardinality::Classes;

/// A query of `rows.len()` relations of one column each, the FROM clause
/// left-deep, and an equality of each pair of `edges` of the given
/// distinct values, each its own class.
fn inner(rows: &[f64], edges: &[(usize, usize, f64)]) -> (Vec<Shape>, Model) {
    let n = rows.len();
    let joins = n.saturating_sub(1);
    let shapes: Vec<Shape> =
        (1..n).map(|k| Shape { kind: Kind::Inner, left: through(k.saturating_sub(1)), right: bit(k), reads: 0, strong: true }).collect();
    let conjuncts = edges
        .iter()
        .enumerate()
        .map(|(c, &(a, b, _))| Conj {
            reads: bit(a) | bit(b),
            op: a.max(b).saturating_sub(1),
            fraction: 1.0_f64,
            key: Some((a, b)),
            class: Some(c),
        })
        .collect();
    let classes = Classes::new(edges.iter().map(|&(a, b, d)| vec![(a, d), (b, d)]).collect());
    let rels = rows
        .iter()
        .map(|&r| Rel {
            rows: r,
            upper: f64::INFINITY,
            most: Vec::new(),
            reads: vec![(Order::None, r)],
            probes: Vec::new(),
            plans: Vec::new(),
            held: 0.0_f64,
            bytes: 0.0_f64,
            gain: 1.0_f64,
        })
        .collect();
    let model = Model {
        rels,
        conjuncts,
        preds: vec![None; joins],
        kinds: vec![Kind::Inner; joins],
        classes,
        orders: Vec::new(),
        spans: (0..n).map(|r| (r, 1)).collect(),
        cost: CostModel::default(),
        want_class: None,
        injected: Vec::new(),
        implied: Vec::new(),
        stars: Vec::new(),
        ranged: super::ranged::Ranges::default(),
    };
    let model = Model { implied: model.implied_classes(), ..model };
    (shapes, model)
}

/// The graph of `shapes` and `model`'s conjuncts.
fn graph(shapes: &[Shape], model: &Model) -> Graph {
    let conjuncts: Vec<(usize, Set)> = model.conjuncts.iter().map(|c| (c.op, c.reads)).collect();
    Graph::new(model.rels.len(), shapes, &conjuncts)
}

/// The pairs joined by DPhyp of a graph of `edges` over `n` relations.
fn pairs(n: usize, edges: &[(usize, usize, f64)]) -> usize {
    let (shapes, model) = inner(&vec![10.0_f64; n], edges);
    let g = graph(&shapes, &model);
    let mut space = Space::new(&g, &model);
    space.dphyp(g.all());
    assert!(space.has(g.all()));
    space.pairs
}

/// Verifies: [DESIGN] RULES.md D300. DPccp enumerates each csg-cmp pair
/// once, as many as Moerkotte and Neumann, "Analysis of Two Existing and
/// One New Dynamic Programming Algorithm for the Generation of Optimal
/// Bushy Join Trees without Cross Products", 2006, §2.3, count. A chain has
/// (n³ − n)/6, a star (n − 1)·2^(n − 2), and a clique
/// (3^n − 2^(n + 1) + 1)/2. Neumann and Radke's countCC, 2018, Fig. 3,
/// counts a chain's n(n + 1)/2 connected subgraphs, stopping past the
/// budget.
#[test]
fn dpccp_enumerates_each_pair_once() {
    let n = 6_usize;
    let chain: Vec<_> = (1..n).map(|k| (k.saturating_sub(1), k, 10.0_f64)).collect();
    let star: Vec<_> = (1..n).map(|k| (0_usize, k, 10.0_f64)).collect();
    let clique: Vec<_> = (0..n).flat_map(|a| (a.saturating_add(1)..n).map(move |b| (a, b, 10.0_f64))).collect();
    // The counts for n = 6, (216 − 6)/6, 5·16 and (729 − 128 + 1)/2.
    assert_eq!(pairs(n, &chain), 35_usize);
    assert_eq!(pairs(n, &star), 80_usize);
    assert_eq!(pairs(n, &clique), 301_usize);
    let (shapes, model) = inner(&[10.0_f64; 6], &chain);
    let chained = graph(&shapes, &model);
    assert_eq!(Space::new(&chained, &model).count(chained.all(), 1000_usize), 21_usize);
    assert!(Space::new(&chained, &model).count(chained.all(), 5_usize) > 5_usize);
}

/// Verifies: [DESIGN] RULES.md D300, D302. Of a chain A - B - C - D whose
/// ends each match one row of their neighbour, which match each other
/// widely, the cheapest plan joins A to B and C to D first, a bushy tree
/// no left-deep order gives.
#[test]
fn the_cheapest_tree_may_be_bushy() {
    let rows = [10.0_f64, 1e4_f64, 1e4_f64, 10.0_f64];
    let (shapes, model) = inner(&rows, &[(0_usize, 1_usize, 1e4_f64), (1, 2, 10.0_f64), (2, 3, 1e4_f64)]);
    let g = graph(&shapes, &model);
    let mut space = Space::new(&g, &model);
    space.dphyp(g.all());
    let best = space.chosen(g.all(), Order::None).unwrap();
    let Some(&Tree::Join { sets: (l, r), .. }) = space.trees.get(best.tree) else { panic!("no join") };
    let halves = [bit(0_usize) | bit(1_usize), bit(2_usize) | bit(3_usize)];
    assert!(halves.contains(&l) && halves.contains(&r), "{l:b} {r:b}");
}

/// Verifies: [DESIGN] RULES.md D302. Equalities chained through one value,
/// `a = b`, `b = c` and `a = c`, are counted once, the implied one not
/// again. A join gives at least one row of a product that has one.
#[test]
fn a_class_of_equalities_is_counted_once() {
    let (shapes, mut model) = inner(&[100.0_f64; 3], &[(0_usize, 1_usize, 100.0_f64), (1, 2, 100.0_f64), (0, 2, 100.0_f64)]);
    model.classes = Classes::new(vec![vec![(0_usize, 100.0_f64), (1, 100.0_f64), (2, 100.0_f64)]]);
    for c in &mut model.conjuncts {
        c.class = Some(0_usize);
    }
    let classed = graph(&shapes, &model);
    let mut space = Space::new(&classed, &model);
    space.dphyp(classed.all());
    assert_eq!(space.table.get(&classed.all()).map(|e| e.rows), Some(100.0_f64));
    let (few_shapes, few) = inner(&[2.0_f64; 3], &[(0_usize, 1_usize, 1e6_f64), (1, 2, 1e6_f64)]);
    let sparse = graph(&few_shapes, &few);
    let mut floored = Space::new(&sparse, &few);
    floored.dphyp(sparse.all());
    assert_eq!(floored.table.get(&sparse.all()).map(|e| e.rows), Some(1.0_f64));
}

/// Verifies: [DESIGN] RULES.md D301. Of `(R0 ⟕ R1) ⋈ R2`, the inner join
/// on R1 and R2, no plan joins R1 and R2 before R0, which would lose R0's
/// rows R1 does not match. Of `R0 ⟕ (R1 ⋈ R2)` the LEFT join's right is
/// not taken apart. The rows of a LEFT join are at least its left's.
#[test]
fn outer_joins_reorder_only_where_sound() {
    let (r0, r1, r2) = (bit(0_usize), bit(1_usize), bit(2_usize));
    let rows = [1000.0_f64, 10.0_f64, 10.0_f64];
    let (mut shapes, mut model) = inner(&rows, &[(1_usize, 2_usize, 10.0_f64)]);
    if let Some(first) = shapes.first_mut() {
        *first = Shape { kind: Kind::Left, left: r0, right: r1, reads: r0 | r1, strong: true };
    }
    model.kinds = vec![Kind::Left, Kind::Inner];
    model.preds = vec![Some(Pred { fraction: 0.001_f64, keys: vec![(0_usize, 1_usize)] }), None];
    let left_first = graph(&shapes, &model);
    let mut space = Space::new(&left_first, &model);
    space.dphyp(left_first.all());
    assert!(!space.has(r1 | r2), "R1 joined to R2 without R0");
    assert!(space.has(left_first.all()));
    assert!(space.table.get(&(r0 | r1)).is_some_and(|e| e.rows >= 1000.0_f64));
    let swapped = [
        Shape { kind: Kind::Left, left: r0, right: r1 | r2, reads: r0 | r1, strong: true },
        Shape { kind: Kind::Inner, left: r1, right: r2, reads: r1 | r2, strong: true },
    ];
    let mut nested = inner(&rows, &[(1_usize, 2_usize, 10.0_f64)]).1;
    nested.kinds = vec![Kind::Left, Kind::Inner];
    nested.preds = vec![Some(Pred { fraction: 0.001_f64, keys: vec![(0_usize, 1_usize)] }), None];
    if let Some(c) = nested.conjuncts.first_mut() {
        c.op = 1_usize;
    }
    let right_nested = graph(&swapped, &nested);
    let mut kept = Space::new(&right_nested, &nested);
    kept.dphyp(right_nested.all());
    assert!(!kept.has(r0 | r1), "the LEFT join's right taken apart");
    assert!(kept.has(right_nested.all()));
}

/// Verifies: [DESIGN] RULES.md D304. Past the budget, a chain of simple
/// edges is planned by linearized DP, a plan no cheaper than exact DP's.
/// Larger than the linearized limit, it is planned by GOO-DP. Each plans the
/// whole.
#[test]
fn the_switch_adapts_to_the_budget() {
    let rows: Vec<f64> = (0..16_u32).map(|r| 10.0_f64 + f64::from(r.wrapping_mul(37) % 1000)).collect();
    let chain: Vec<_> = (1..16_usize).map(|k| (k.saturating_sub(1), k, 50.0_f64)).collect();
    let (shapes, model) = inner(&rows, &chain);
    let g = graph(&shapes, &model);
    let mut exact = Space::new(&g, &model);
    assert_eq!(adaptive(&mut exact, (10_000_usize, 100_usize)), Algorithm::DPccp);
    let optimum = exact.chosen(g.all(), Order::None).unwrap().cost;
    let mut linear = Space::new(&g, &model);
    assert_eq!(adaptive(&mut linear, (10_usize, 100_usize)), Algorithm::Linearized);
    let found = linear.chosen(g.all(), Order::None).unwrap().cost;
    assert!(found >= optimum * 0.999_999_f64, "{found} below the optimum {optimum}");
    let mut guided = Space::new(&g, &model);
    assert_eq!(adaptive(&mut guided, (10_usize, 8_usize)), Algorithm::GooDp);
    assert!(guided.chosen(g.all(), Order::None).unwrap().cost >= optimum * 0.999_999_f64);
}

/// Verifies: [DESIGN] RULES.md D387. The keys of a chain of inner joins
/// make one class of the columns they make equal, and two relations it
/// joins through a third take the key it implies, the left's column first.
/// A chain with an outer join takes none.
#[test]
fn a_class_implies_keys_of_relations_no_conjunct_joins() {
    let (_, model) = inner(&[10.0_f64, 10.0_f64, 1000.0_f64], &[(0, 2, 10.0_f64), (1, 2, 10.0_f64)]);
    assert_eq!(model.implied, vec![(vec![0, 1, 2], bit(0) | bit(1) | bit(2))]);
    assert_eq!(model.implied_keys((bit(1), bit(0))), vec![(1, 0)]);
    assert_eq!(model.implied_keys((bit(0), bit(1) | bit(2))), vec![(0, 1)]);
    let mut outer = model;
    outer.kinds = vec![Kind::Left, Kind::Inner];
    outer.implied = outer.implied_classes();
    assert_eq!(outer.implied_keys((bit(0), bit(1))), Vec::new());
}

/// Verifies: [DESIGN] RULES.md D1045. A range join is offered as a plan
/// of no order, whatever its left's, as its rows keep none. The nested
/// loop of the same operands is the plan of the left's order.
#[test]
fn a_range_join_is_a_plan_of_no_order() {
    let (shapes, mut model) = inner(&[100.0_f64, 100.0_f64], &[(0_usize, 1_usize, 10.0_f64)]);
    // The conjunct is a comparison by order, no equality, and the left is
    // read in an order too, at a cost.
    model.conjuncts[0].key = None;
    model.conjuncts[0].class = None;
    model.ranged = super::ranged::Ranges { conjuncts: vec![true], preds: Vec::new() };
    model.rels[0].reads.push((Order::Class(0), 150.0_f64));
    model.rels[1].reads.push((Order::Class(0), 150.0_f64));
    model.implied = model.implied_classes();
    let g = graph(&shapes, &model);
    let mut space = Space::new(&g, &model);
    space.dphyp(g.all());
    let entry = &space.table[&g.all()];
    let how = |tree: usize| match space.trees.get(tree) {
        Some(Tree::Join { how, .. }) => Some(*how),
        Some(Tree::Leaf { .. }) | None => None,
    };
    let ranged: Vec<Order> = entry.cands.iter().filter(|c| how(c.tree) == Some(Method::Range)).map(|c| c.order).collect();
    assert_eq!(ranged, [Order::None], "{:?}", entry.cands);
    let ordered = entry.of_order(Order::Class(0)).expect("a plan of the left's order");
    assert_eq!(how(ordered.tree), Some(Method::Nested));
}

/// `graph`, with the stars of `model`'s classes whose columns `keyed`
/// holds, within `budget`.
fn starred(shapes: &[Shape], model: &Model, keyed: &[usize], budget: usize) -> Graph {
    graph(shapes, model).implying(&model.stars_of(&|c| keyed.contains(&c)), budget)
}

/// Verifies: [DESIGN] RULES.md D1204. Of `p = l AND ps = l`, P's column a
/// key of it, the graph joins P to PS by the key the class implies, and
/// the cheapest plan joins the filtered P to PS before L. With no key the
/// graph has no such edge and the two are never joined alone. A chain with
/// an outer join has no class, so no star.
#[test]
fn a_key_of_a_class_joins_its_other_relations() {
    let (p, l, ps) = (bit(0_usize), bit(1_usize), bit(2_usize));
    let (shapes, mut model) = inner(&[100.0_f64, 60_000.0_f64, 8000.0_f64], &[(0, 1, 2000.0_f64), (1, 2, 2000.0_f64)]);
    model.classes = Classes::new(vec![vec![(0_usize, 2000.0_f64), (1, 2000.0_f64), (2, 2000.0_f64)]]);
    for c in &mut model.conjuncts {
        c.class = Some(0_usize);
    }
    assert_eq!(model.stars_of(&|c| c == 0), vec![(0_usize, l | ps)]);
    assert_eq!(model.stars_of(&|_| false), Vec::new());
    let plain = graph(&shapes, &model);
    assert!(!plain.connected(p, ps));
    let mut unkeyed = Space::new(&plain, &model);
    unkeyed.dphyp(plain.all());
    assert!(!unkeyed.has(p | ps), "P joined to PS with no edge");
    let g = starred(&shapes, &model, &[0], 10_000_usize);
    assert!(g.connected(p, ps) && g.connected(ps, p));
    let mut space = Space::new(&g, &model);
    space.dphyp(g.all());
    assert_eq!(space.table.get(&(p | ps)).map(|e| e.rows), Some(400.0_f64));
    let applied = space.applies(p, ps).unwrap();
    assert!(applied.conjuncts.is_empty() && applied.op.is_none());
    assert_eq!(space.keys(&applied, (p, ps)), vec![(0, 2)]);
    let best = space.chosen(g.all(), Order::None).unwrap();
    let Some(&Tree::Join { sets, .. }) = space.trees.get(best.tree) else { panic!("no join") };
    assert!(sets == (p | ps, l) || sets == (l, p | ps), "{sets:?}");
    assert!(best.cost < unkeyed.chosen(plain.all(), Order::None).unwrap().cost);
    let mut outer = model;
    outer.kinds = vec![Kind::Left, Kind::Inner];
    outer.implied = outer.implied_classes();
    assert_eq!(outer.stars_of(&|_| true), Vec::new());
}

/// Verifies: [DESIGN] RULES.md D1204. The stars are offered from the
/// relation of fewest rows and taken only within the budget. A chain of
/// 12 relations each keyed, a clique of 261,625 pairs with every star,
/// keeps its work within the budget, here its own 286 pairs as no star
/// fits. A chain of 6 takes every star, the clique's 301 pairs. A budget
/// its own work passes leaves a graph as it was.
#[test]
fn stars_are_taken_only_within_the_budget() {
    let chain = |n: usize| (1..n).map(|k| (k.saturating_sub(1), k, 10.0_f64)).collect::<Vec<_>>();
    let all_keyed: Vec<usize> = (0..12).collect();
    let dp = |g: &Graph, model: &Model| {
        let mut space = Space::new(g, model);
        space.dphyp(g.all());
        assert!(space.has(g.all()));
        space.pairs
    };
    let (shapes, model) = inner(&[10.0_f64; 12], &chain(12));
    let bounded = starred(&shapes, &model, &all_keyed, 10_000_usize);
    assert!(bounded.work(usize::MAX) <= 10_000_usize);
    assert_eq!(dp(&bounded, &model), 286_usize);
    let clique = starred(&shapes, &model, &all_keyed, usize::MAX);
    // 4,095 connected subgraphs and (3^12 − 2^13 + 1)/2 pairs.
    assert_eq!(clique.work(usize::MAX), 265_720_usize);
    let (six, mut few) = inner(&[10.0_f64, 20.0_f64, 30.0_f64, 40.0_f64, 50.0_f64, 5.0_f64], &chain(6));
    assert_eq!(dp(&starred(&six, &few, &all_keyed, 10_000_usize), &few), 301_usize);
    // The chain's own work is 21 subgraphs and 35 pairs.
    assert_eq!(graph(&six, &few).work(usize::MAX), 56_usize);
    assert_eq!(dp(&starred(&six, &few, &all_keyed, 55_usize), &few), 35_usize);
    // A budget of the work of the chain with one star takes the star of
    // the relation of fewest rows, the last, and no other.
    let with_one = starred(&six, &few, &[5], usize::MAX).work(usize::MAX);
    let one = starred(&six, &few, &all_keyed, with_one);
    assert!(one.connected(bit(5), bit(0)) && !one.connected(bit(1), bit(3)), "{}", one.work(usize::MAX));
    few.rels[5].rows = 1e6_f64;
    let with_first = starred(&six, &few, &[0], usize::MAX).work(usize::MAX);
    let other = starred(&six, &few, &all_keyed, with_first);
    assert!(other.connected(bit(0), bit(5)) && other.connected(bit(0), bit(3)) && !other.connected(bit(1), bit(3)));
}

/// Verifies: [DESIGN] RULES.md D540. An index join gives the left rows its
/// kind asks for, and a full join has no index join, as no probe of the
/// right's index finds the right's unmatched rows.
#[test]
fn a_full_join_has_no_index_join() {
    use crate::physical::indexed::EquiKind;
    assert_eq!(super::realize::equi_kind(Kind::Inner), Some(EquiKind::Inner));
    assert_eq!(super::realize::equi_kind(Kind::Left), Some(EquiKind::Left));
    assert_eq!(super::realize::equi_kind(Kind::Semi), Some(EquiKind::Semi));
    assert_eq!(super::realize::equi_kind(Kind::Anti), Some(EquiKind::Anti));
    assert_eq!(super::realize::equi_kind(Kind::Full), None);
}
