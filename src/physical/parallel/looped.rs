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
use super::{Asked, built, calm_cond};

/// Whether the index join `plan` takes part in probes made on threads, as
/// one a worker joins alone does.
pub(crate) fn probes_on_threads(plan: &Plan) -> bool {
    let Plan::IndexJoin { outer, spatial: None, probe, cond, .. } = plan else { return false };
    let gives_as_read = !matches!(outer, Preserved::Both(_));
    gives_as_read && !matches!(probe, JoinProbe::Predicate { .. }) && cond.as_deref().is_none_or(calm_cond)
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
