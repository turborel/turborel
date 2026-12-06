//! \[DESIGN\] (RULES.md D1114, D3985) The left operand of an index join
//! whose probes are made on threads. A join takes part if a worker
//! evaluates its condition alone and it gives each left row's rows as it
//! reads that row (`exec/parallel/looped.rs`). Its left operand's part is
//! then marked by its rows alone, of a table kept by column too. Its rows
//! are joined row by row on the part's threads, so the reason a scan by
//! batch of such a table stays serial (RULES.md D291) does not hold of
//! it. The planner prices the join's probes as shared by those threads
//! (`cost/hashed.rs`, `probing_speedup`), and this marking runs them so.

use super::super::{JoinProbe, Plan, Preserved};
use super::{Asked, MAX_DEPTH, built, calm_cond};
use crate::storage::cost_of;

/// \[DESIGN\] (RULES.md D1114) The rows of a scan a probe of an index
/// join costs about, a walk of the index and a read of its row. A morsel
/// of probes takes the rows of a morsel of a scan over this. The value
/// came of a sweep of the divisor.
pub(crate) const PROBE_SHARE: usize = 16;

/// Whether the index join `plan` takes part in probes made on threads, as
/// one a worker joins alone does.
pub(crate) fn probes_on_threads(plan: &Plan) -> bool {
    let Plan::IndexJoin { outer, spatial: None, probe, cond, .. } = plan else { return false };
    let gives_as_read = !matches!(outer, Preserved::Both(_));
    gives_as_read && !matches!(probe, JoinProbe::Predicate { .. }) && cond.as_deref().is_none_or(calm_cond)
}

/// \[DESIGN\] (RULES.md D3989) The rows of work beyond its own that a
/// row the stream `plan` reads costs in the index joins that are steps of
/// it, `read` the rows the stream reads, `depth` below the part's top.
/// Each row reaching such a join costs `PROBE_SHARE` rows of work, and as
/// many rows reach it, of each row read, as its left is estimated to give
/// over the rows read.
pub(super) fn probe_work(plan: &Plan, read: f64, depth: usize) -> f64 {
    if depth >= MAX_DEPTH || read <= 0.0_f64 {
        return 0.0_f64;
    }
    let deeper = depth.saturating_add(1);
    if let Plan::IndexJoin { left, .. } = plan
        && probes_on_threads(plan)
    {
        let reaching = left.est().map_or(1.0_f64, |rows| (rows / read).min(1.0_f64));
        return reaching * cost_of(PROBE_SHARE) + probe_work(left, read, deeper);
    }
    let below: Option<&Plan> =
        if let Plan::Filter { input, .. } | Plan::Project { input, .. } | Plan::HashJoin { left: input, .. } | Plan::OuterJoin { left: input, .. } =
            plan
        {
            Some(input)
        } else if let Plan::SemiJoin(s) = plan {
            Some(&s.left)
        } else if let Plan::Counted(c) = plan {
            Some(&c.input)
        } else if let Plan::Unnest(u) = plan {
            Some(&u.input)
        } else {
            None
        };
    below.map_or(0.0_f64, |input| probe_work(input, read, deeper))
}

/// Marks the parts of the left operand of `plan`, `deeper` below the
/// root, as a built operand's are, if it is an index join whose probes
/// are made on threads. Gives whether it was one.
pub(super) fn looped_left(asked: Asked<'_>, plan: &mut Plan, deeper: usize) -> bool {
    if !probes_on_threads(plan) {
        return false;
    }
    let Plan::IndexJoin { left, .. } = plan else { return false };
    built(asked, left, deeper);
    true
}
