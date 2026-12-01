//! \[DESIGN\] An outer join as a range join (RULES.md D580). A LEFT join's
//! left rows search its right operand sorted, and each left row no pair is
//! kept of is given with nulls [ISO/IEC 9075:1992 §7.5 GR1c, GR3-GR5]. A
//! RIGHT join is the LEFT one of its operands swapped, put back in order by
//! a projection. A FULL join keeps the right's unmatched rows too, which no
//! search finds, and stays as it is (`physical/join.rs`). The whole `<join
//! condition>` must be unable to raise, so no conjunct is an operand's own
//! (`Plan::OuterJoin`). Each is judged only of the pairs it is of.

use super::planned::{Made, range_plan};
use crate::logical::{Cond, LogicalPlan, OuterJoin};
use crate::physical::join::Flip;
use crate::physical::shown::Shown;
use crate::physical::{Built, PhysicalPlanner};

impl PhysicalPlanner<'_> {
    /// The outer join `kind` of `left` and `right` on `cond` as a range
    /// join, if it is LEFT or RIGHT and may be one, estimated cheapest.
    pub(in crate::physical) fn range_outer_join(
        &self,
        (kind, cond): (OuterJoin, &Cond),
        (left, right): (&LogicalPlan, &LogicalPlan),
    ) -> Option<Built> {
        // The preserved operand searches. That is the left of a LEFT join,
        // and the right of a RIGHT one, as the left of the join swapped.
        let (probe, build) = match kind {
            OuterJoin::Left => (left, right),
            OuterJoin::Right => (right, left),
            OuterJoin::Full => return None,
        };
        let flip = Flip { width: left.width(), right_width: right.width() };
        let swapped = kind == OuterJoin::Right;
        let on = if swapped { flip.cond(cond.clone()) } else { cond.clone() };
        let mut parts = Vec::new();
        crate::logical::split_and(on.clone(), &mut parts);
        // A geometry relationship is the geometry join's, as of an inner join.
        if !self.searchable(&on, probe.width()) || parts.iter().any(|c| crate::physical::spatial::recognized(c).is_some()) {
            return None;
        }
        let est = self.estimating(|e| e.outer_card((kind, cond), (left, right))).rows;
        let way = self.range_way(&on, (probe, build), (est, true))?;
        if way.cost >= self.joined_otherwise(&on, (probe, build), &way.ranged) {
            return None;
        }
        let names = self.shown.then(|| left.names().into_iter().chain(right.names()).collect::<Vec<String>>());
        let shown = Shown::of(names.as_deref());
        let flipped = flip.names(shown);
        let of_pair = if swapped { Shown::of(flipped.as_deref()) } else { shown };
        let (p, b) = (self.build_node(probe, &[]), self.build_node(build, &[]));
        let made = Made { outer: true, widths: (probe.width(), build.width()), full: on, shown: of_pair, est };
        let plan = range_plan(way.ranged, (p.plan, b.plan), made);
        // Its rows keep no order, as `physical/range/planned.rs` says.
        Some(Built::unordered(if swapped { flip.restored(plan, of_pair) } else { plan }))
    }
}
