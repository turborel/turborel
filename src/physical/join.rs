//! \[DESIGN\] Equality joins. A filter over a product whose condition
//! equates a column of each operand is planned as a hash join. It reads
//! one operand once into a hash table and pairs each row of the other with
//! only the rows whose keys are equal, rather than with every row.
//!
//! The rows are those the filter keeps, each left row's matches in the
//! order of the right operand, the right built. The equalities are
//! evaluated only on the pairs they could hold for, and the rest of the
//! condition only on the pairs they keep. So the condition must not be
//! able to raise an error (RULES.md D15). A conjunct that can, reading one
//! operand's columns alone, is moved onto that operand before, over a
//! guard (`optimizer::PushRaisingFilterIntoProduct`). The rest is then
//! this filter's. An outer join is planned the same way, on the equalities
//! of its `<join condition>`. A conjunct of it that can raise and reads
//! one operand's columns alone is evaluated on every row of that operand
//! when the other has a row, before it is matched. In an inner or a LEFT
//! outer join, a few left rows may each probe an index of the right
//! operand's table instead. In a RIGHT one, a few right rows may probe the
//! left's. This is done if it is estimated cheaper than reading the table
//! whole (`physical/indexed.rs`).
//!
//! The operand built is the one of fewer estimated rows (`rows_of`). An
//! inner join whose right operand has more is the join of its operands
//! swapped, the left built, unless the left's order is the order asked
//! for. A RIGHT outer join is the LEFT one of its operands swapped, unless
//! its left has more. Each is under a projection putting the columns back
//! in order (`Flip`). Swapped, the other operand is read first. Of
//! operands that can both raise an error, the other's may be raised, as
//! evaluation order is implementation-dependent [ISO/IEC 9075:1992
//! §3.3.4.4] (D15). Whether one is raised is the same, as each operand is
//! read whole either way. A RIGHT join keeping a conjunct that can raise,
//! an operand's own, is swapped too. The LEFT join judges each operand's
//! own conjunct of its rows when the other has a row, as the RIGHT one
//! does, so whether one is raised is the same.

mod single;

pub(super) use single::{chained, implied, judged, single};

use super::collated::{Lifted, lifted};
use super::indexed::{EquiKind, Equijoin, Fixed, index_join, right_index_join};
use super::shown::Shown;
use super::{Built, PhysicalPlanner, Plan, of_left};
use crate::logical::{
    Cond, Expr, LogicalPlan, OuterJoin, SortKey, and_all, column_name, cond_columns, judged_by_sets, map_cond_columns, render_cond,
    render_expr, split_and,
};
use crate::value::CompOp;

/// \[DESIGN\] A key of a join on keys. It is a column of its left operand
/// and a column of its right whose values match, each row found through a
/// hash table of them. They match if equal [X3.135-1986 §5.11], a null
/// matching nothing. If `nulls`, they match if not distinct [ISO/IEC
/// 9075-2:2023 §8.15], a null matching a null, as IS NOT DISTINCT FROM
/// says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JoinKey {
    /// The left operand's column.
    pub left: usize,
    /// The right operand's column.
    pub right: usize,
    /// A null matches a null.
    pub nulls: bool,
}

impl PhysicalPlanner<'_> {
    /// `cond` over `input` as a hash join, if `input` is a product and
    /// `cond` equates a column of each of its operands and cannot raise an
    /// error. The conjuncts that are not such equalities filter its rows.
    /// Geometry joins can instead prove matching SRIDs and probe envelopes
    /// even though the scalar function can raise on unconstrained values.
    pub(super) fn hash_join(&self, cond: &Cond, input: &LogicalPlan, want: &[SortKey]) -> Option<Built> {
        let LogicalPlan::Product { left, right } = input else { return None };
        // A conjunct raises nothing by its columns' declared types, as a
        // bound `NEXT_ID - 20` of an INTEGER column (RULES.md D776).
        if cond.can_raise() && self.cond_raises(cond, (left, right)) {
            return self.whole().spatial_join(cond, (left, right), want);
        }
        if let Some(Lifted { cond, left, right, kept }) = lifted(cond, left, right) {
            return Some(self.build_node(&kept_join(cond, (left, right), kept), want));
        }
        // An index's prefix the right's own filter fixes, if it is then
        // probed (`indexed/fixed.rs`, RULES.md D761).
        if let Some(Fixed { cond, left, kept }) = self.fixed_prefix(cond, left, right) {
            let built = self.build_node(&kept_join(cond, (left, (**right).clone()), kept), want);
            if probes(&built.plan) {
                return Some(built);
            }
        }
        let width = left.width();
        let mut conjuncts = Vec::new();
        split_and(cond.clone(), &mut conjuncts);
        let (mut keys, mut rest) = (Vec::new(), Vec::new());
        // A period predicate's equalities are keys too (RULES.md D581).
        for c in super::range::expanded_periods(conjuncts) {
            match equated(&c, width) {
                Some(key) => keys.push(key),
                None => rest.push(c),
            }
        }
        if keys.is_empty() {
            return self.whole().comparison_join(cond, (left, right), want);
        }
        let names = self.names_of(input);
        let shown = Shown::of(names.as_deref());
        let est = self.estimating(|e| e.filter_card(cond, input)).rows;
        // As in a product, the rows come in the order of the left operand,
        // which a row goal passes to as each of its rows gives its matches
        // (`goals.rs`).
        let want_left = of_left(want, width);
        let l = self.divided(|| self.per_row(est, left)).build_node(left, want_left);
        let r = self.whole().build_node(right, &[]);
        let ordered = !want_left.is_empty() && l.ordered;
        // A few left rows each probing an index of the right's table.
        if let Some(pairs) = plain(&keys)
            && let Some((probing, rows, rest)) = self.probed_bounded((left, right), (&pairs, rest.clone()), (&r.plan, Some(&l.plan)))
        {
            let join = Equijoin { width, keys: &pairs, rest, outer: EquiKind::Inner };
            return Some(Built { plan: index_join(probing, join, (l.plan, rows), shown), ordered });
        }
        // Of keys of one column one is hashed and the others judged of the
        // matched rows, but those an operand implies, which stay keys
        // (`join/single.rs`, RULES.md D1206).
        let rank = |k: JoinKey| self.distinct_of(left, k.left).max(self.distinct_of(right, k.right));
        let (keys, rest) = single::parted((keys, rest), (left, right, width), rank);
        // The left built instead, if it has fewer rows; its order is lost.
        if !ordered && self.larger(right, left) {
            let flip = Flip { width, right_width: right.width() };
            let flipped = flip.names(shown);
            let of_flipped = Shown::of(flipped.as_deref());
            let rest = rest.into_iter().map(|c| flip.cond(c)).collect();
            let join = hashed((r.plan, l.plan), swapped_keys(&keys), rest, (flip.right_width, of_flipped, est));
            return Some(Built::unordered(flip.restored(join, of_flipped)));
        }
        Some(Built { plan: hashed((l.plan, r.plan), keys, rest, (width, shown, est)), ordered })
    }

    /// Whether `a` is estimated to give more rows than `b`.
    fn larger(&self, a: &LogicalPlan, b: &LogicalPlan) -> bool {
        self.estimating(|e| e.rows(a) > e.rows(b))
    }
}

/// The hash join of `left` and `right` on `keys`, the left `width` columns
/// wide, its rows filtered by the rest of the condition, `rest`, over its
/// pairs' columns, described as `shown` says.
pub(super) fn hashed(
    (left, right): (Plan, Plan),
    keys: Vec<JoinKey>,
    rest: Vec<Cond>,
    (width, shown, est): (usize, Shown<'_>, f64),
) -> Plan {
    let detail = shown.text(|names| keys_detail(&keys, names, width));
    let join = Plan::HashJoin { left: Box::new(left), right: Box::new(right), keys, detail, est };
    match and_all(rest).map(judged_by_sets) {
        Some(c) => Plan::Filter { detail: shown.text(|names| render_cond(&c, names)), cond: c, est, of_read: false, input: Box::new(join) },
        None => join,
    }
}

/// A join of operands `width` and `right_width` columns wide, planned as
/// the join of its operands swapped. The columns of its pairs, its keys
/// and its conditions are the swapped join's, and a projection puts them
/// back in order.
#[derive(Clone, Copy)]
pub(super) struct Flip {
    pub(super) width: usize,
    pub(super) right_width: usize,
}

impl Flip {
    /// The place of the join's column `i` in the swapped join's pairs.
    fn column(self, i: usize) -> usize {
        i.checked_sub(self.width).unwrap_or_else(|| i.saturating_add(self.right_width))
    }

    /// `c`, over the join's columns, over the swapped join's.
    pub(super) fn cond(self, c: Cond) -> Cond {
        map_cond_columns(c, &|i| self.column(i))
    }

    /// The names of the join's columns, `shown` gives, in the swapped
    /// join's order, if the plan is shown.
    pub(super) fn names(self, shown: Shown<'_>) -> Option<Vec<String>> {
        shown.names().map(|names| names.iter().skip(self.width).chain(names.iter().take(self.width)).cloned().collect())
    }

    /// The swapped join `joined`, its columns described as `flipped`
    /// says, under a projection putting its columns in the join's order.
    pub(super) fn restored(self, joined: Plan, flipped: Shown<'_>) -> Plan {
        let exprs: Vec<Expr> = (0..self.width.saturating_add(self.right_width)).map(|i| Expr::Column(self.column(i))).collect();
        let detail = flipped.text(|names| exprs.iter().map(|e| render_expr(e, names)).collect::<Vec<_>>().join(", "));
        Plan::Project { exprs, detail, input: Box::new(joined) }
    }
}

/// A join's keys, each of a left column and a right column, as the keys
/// of the join of its operands swapped.
fn swapped_keys(keys: &[JoinKey]) -> Vec<JoinKey> {
    keys.iter().map(|k| JoinKey { left: k.right, right: k.left, nulls: k.nulls }).collect()
}

/// `keys` as the pairs of columns an index join probes by, if each is an
/// equality. A probe by a null finds nothing, so a key on which a null
/// matches a null [ISO/IEC 9075-2:2023 §8.15] is hashed alone.
fn plain(keys: &[JoinKey]) -> Option<Vec<(usize, usize)>> {
    keys.iter().map(|k| (!k.nulls).then_some((k.left, k.right))).collect()
}

/// The keys `keys` of a join whose left operand is `width` columns wide,
/// as text, of its pairs' column `names`. Each is an equality, or IS NOT
/// DISTINCT FROM.
pub(super) fn keys_detail(keys: &[JoinKey], names: &[String], width: usize) -> String {
    keys.iter()
        .map(|k| {
            let matched = if k.nulls { "IS NOT DISTINCT FROM" } else { "=" };
            format!("{} {matched} {}", column_name(names, k.left), column_name(names, k.right.saturating_add(width)))
        })
        .collect::<Vec<_>>()
        .join(" AND ")
}

/// The key `c` is, of a column of the left operand of a product and one of
/// the right, numbered in it, the left `width` columns wide. It is "left =
/// right" or "right = left". A key of IS NOT DISTINCT FROM is NOT (left IS
/// DISTINCT FROM right) [ISO/IEC 9075-2:2023 §8.15 SR6], either way round.
pub(super) fn equated(c: &Cond, width: usize) -> Option<JoinKey> {
    let (a, b, nulls) = match c {
        Cond::Compare(Expr::Column(a), CompOp::Eq, Expr::Column(b)) => (*a, *b, false),
        Cond::Not(inner) => {
            let Cond::Distinct(Expr::Column(a), Expr::Column(b)) = &**inner else { return None };
            (*a, *b, true)
        }
        Cond::Compare(..)
        | Cond::Const(_)
        | Cond::Or(..)
        | Cond::And(..)
        | Cond::Is(..)
        | Cond::Distinct(..)
        | Cond::IsNull(..)
        | Cond::Like(..)
        | Cond::Exists(_)
        | Cond::Unique(..)
        | Cond::Quantified(..)
        | Cond::Match { .. }
        | Cond::In(..)
        | Cond::Value(_) => return None,
    };
    if a < width && b >= width {
        Some(JoinKey { left: a, right: b.saturating_sub(width), nulls })
    } else if b < width && a >= width {
        Some(JoinKey { left: b, right: a.saturating_sub(width), nulls })
    } else {
        None
    }
}

/// The conjuncts of an outer join's `<join condition>` parted, the first
/// `width` columns of its pairs the left's. Its keys are the equalities of
/// a column of each. The rest are those that cannot raise an error. Its
/// own are those that can, of the left's columns alone or of none, and of
/// the right's alone, renumbered as its own. If one that can raise reads
/// both operands' columns, every conjunct is the rest's, and every pair is
/// then judged (RULES.md D15).
pub(super) struct Parted {
    keys: Vec<JoinKey>,
    rest: Vec<Cond>,
    own: (Vec<Cond>, Vec<Cond>),
}

impl Parted {
    pub(super) fn of(cond: &Cond, width: usize) -> Parted {
        let mut conjuncts = Vec::new();
        split_and(cond.clone(), &mut conjuncts);
        // Whether a conjunct reads the left's columns alone, or none.
        let lefts = |c: &Cond| {
            let mut columns = Vec::new();
            cond_columns(c, &mut columns);
            columns.iter().all(|&i| i < width)
        };
        let rights = |c: &Cond| {
            let mut columns = Vec::new();
            cond_columns(c, &mut columns);
            columns.iter().all(|&i| i >= width)
        };
        let apart = conjuncts.iter().filter(|c| c.can_raise()).all(|c| lefts(c) || rights(c));
        let mut parted = Parted { keys: Vec::new(), rest: Vec::new(), own: (Vec::new(), Vec::new()) };
        for c in conjuncts {
            if !apart {
                parted.rest.push(c);
            } else if c.can_raise() && lefts(&c) {
                parted.own.0.push(c);
            } else if c.can_raise() {
                parted.own.1.push(map_cond_columns(c, &|i| i.saturating_sub(width)));
            } else if let Some(key) = equated(&c, width) {
                parted.keys.push(key);
            } else {
                parted.rest.push(c);
            }
        }
        parted
    }

    /// It, of the join planned as `flip` says. Each operand's own
    /// conditions, over its own columns, become the other's.
    fn flipped(self, flip: Flip) -> Parted {
        let Parted { keys, rest, own: (of_left, of_right) } = self;
        Parted { keys: swapped_keys(&keys), rest: rest.into_iter().map(|c| flip.cond(c)).collect(), own: (of_right, of_left) }
    }

    /// Whether the join has keys and no conjunct that can raise an error
    /// (one that can would be an operand's own).
    fn keyed_alone(&self) -> bool {
        !self.keys.is_empty() && self.own.0.is_empty() && self.own.1.is_empty()
    }
}

impl PhysicalPlanner<'_> {
    /// [ISO/IEC 9075:1992 §7.5] The outer join of `left` and `right` on
    /// `cond`. It joins on the equalities of a column of each, through a
    /// hash table, and judges the rest of the condition on the pairs they
    /// keep. A conjunct that can raise an error is evaluated on every row
    /// of the operand whose columns it reads alone when the other has a
    /// row, as on every row of their product [GR1c], before the row is
    /// matched. If one reads both's, or the join has no keys, all of the
    /// condition is evaluated on every pair (RULES.md D15). Its rows come in the order
    /// of `left`, unless the unmatched rows of a preserved `right` follow
    /// them, or it is a RIGHT join planned as the LEFT one of its operands
    /// swapped.
    #[inline(never)]
    pub(super) fn outer_join(&self, (kind, cond): (OuterJoin, &Cond), left: &LogicalPlan, right: &LogicalPlan, want: &[SortKey]) -> Built {
        // A key computed under the join is computed of every row of its
        // operand, the other's empty or not, so one that can raise by its
        // columns' declared types stays in the condition (RULES.md D1086).
        let raises = cond.can_raise() && self.cond_raises(cond, (left, right));
        if !raises && let Some(Lifted { cond, left, right, kept }) = lifted(cond, left, right) {
            let joined = LogicalPlan::OuterJoin { kind, cond, left: Box::new(left), right: Box::new(right) };
            let plan = LogicalPlan::Project { exprs: kept, input: Box::new(joined) };
            return self.build_node(&plan, want);
        }
        // A spatial condition probes an R-tree instead (`indexed/spatial/outer.rs`).
        if let Some(built) = self.spatial_outer_join((kind, cond), (left, right), want) {
            return built;
        }
        // A comparison by order searches a sorted operand (`physical/range/outer.rs`).
        if let Some(built) = self.range_outer_join((kind, cond), (left, right)) {
            return built;
        }
        let width = left.width();
        let parted = Parted::of(cond, width);
        let est = self.estimating(|e| e.outer_card((kind, cond), (left, right))).rows;
        let both = self.shown.then(|| left.names().into_iter().chain(right.names()).collect::<Vec<String>>());
        let shown = Shown::of(both.as_deref());
        let want_left = if kind.keeps_right() { &[] } else { of_left(want, width) };
        let (l, r) = (self.build_node(left, want_left), self.build_node(right, &[]));
        let ordered = !want_left.is_empty() && l.ordered;
        // A LEFT join may have a few left rows each probe an index of the
        // right's table. A RIGHT join may have a few right rows probe the left's.
        let pairs = plain(&parted.keys).unwrap_or_default();
        let swapped: Vec<(usize, usize)> = pairs.iter().map(|&(a, b)| (b, a)).collect();
        let probed = if !parted.keyed_alone() || pairs.len() != parted.keys.len() {
            None
        } else if kind == OuterJoin::Left {
            self.probed_instead((left, right), &pairs, (&r.plan, Some(&l.plan))).map(|p| (p, false))
        } else if kind == OuterJoin::Right {
            self.probed_instead((right, left), &swapped, (&l.plan, Some(&r.plan))).map(|p| (p, true))
        } else {
            None
        };
        if let Some(((probing, rows), true)) = probed {
            return Built::unordered(right_index_join(probing, (&swapped, parted.rest), (r.plan, rows), ((width, right.width()), shown)));
        }
        if let Some(((probing, rows), false)) = probed {
            let join = Equijoin { width, keys: &pairs, rest: parted.rest, outer: EquiKind::Left };
            return Built { plan: index_join(probing, join, (l.plan, rows), shown), ordered };
        }
        // A RIGHT join as the LEFT one of its operands swapped, which
        // builds its left, each operand's own condition the other's.
        if kind == OuterJoin::Right && !parted.keys.is_empty() && !self.larger(left, right) {
            let flip = Flip { width, right_width: right.width() };
            let flipped = flip.names(shown);
            let of_flipped = Shown::of(flipped.as_deref());
            let detail = of_flipped.text(|names| render_cond(&flip.cond(cond.clone()), names));
            let join =
                hashed_outer(OuterJoin::Left, (r.plan, l.plan), parted.flipped(flip), ((flip.right_width, width), detail, of_flipped, est));
            return Built::unordered(flip.restored(join, of_flipped));
        }
        let shown_cond = shown.text(|names| render_cond(cond, names));
        let plan = hashed_outer(kind, (l.plan, r.plan), parted, ((width, right.width()), shown_cond, shown, est));
        Built { plan, ordered }
    }
}

/// The outer join `kind` of `left` and `right`, of degrees `widths`, on
/// its condition `parted`, as text `detail`, over its pairs' columns,
/// described as `shown` says, estimated to give `est` rows.
pub(super) fn hashed_outer(
    kind: OuterJoin,
    (left, right): (Plan, Plan),
    parted: Parted,
    (widths, detail, shown, est): ((usize, usize), String, Shown<'_>, f64),
) -> Plan {
    let Parted { keys, mut rest, own } = parted;
    let width = widths.0;
    let detail =
        if keys.is_empty() { detail } else { shown.text(|names| format!("{detail}  (hashed on {})", keys_detail(&keys, names, width))) };
    let own = if keys.is_empty() {
        rest.extend(own.0);
        rest.extend(own.1.into_iter().map(|c| map_cond_columns(c, &|i| i.saturating_add(width))));
        None
    } else {
        let (of_left, of_right) = (and_all(own.0).map(judged_by_sets), and_all(own.1).map(judged_by_sets));
        (of_left.is_some() || of_right.is_some()).then(|| Box::new((of_left, of_right)))
    };
    Plan::OuterJoin {
        kind,
        left: Box::new(left),
        right: Box::new(right),
        keys,
        cond: and_all(rest).map(judged_by_sets),
        own,
        widths,
        detail,
        est,
    }
}

/// The join of `left` and `right` on `cond`, its own columns of the pairs
/// those `kept` gives.
fn kept_join(cond: Cond, (left, right): (LogicalPlan, LogicalPlan), kept: Vec<Expr>) -> LogicalPlan {
    let product = LogicalPlan::Product { left: Box::new(left), right: Box::new(right) };
    let joined = LogicalPlan::Filter { cond, input: Box::new(product) };
    LogicalPlan::Project { exprs: kept, input: Box::new(joined) }
}

/// Whether `plan`, a projection of a join, is of an index nested-loop join.
fn probes(plan: &Plan) -> bool {
    let Plan::Project { input, .. } = plan else { return false };
    matches!(**input, Plan::IndexJoin { .. })
}
