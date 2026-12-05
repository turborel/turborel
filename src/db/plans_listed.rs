//! \[EXTENSION\] The plan a statement reads or changes rows by, noted in
//! its session's activity (RULES.md D2545) and listed with
//! INFORMATION_SCHEMA.STATEMENT_PLANS (RULES.md D3573). A plan not kept is
//! hashed and listed only by a statement that reads the CPU clock. A kept
//! plan is listed by its first execution in each listing, the rest reading
//! one count, so no statement of a busy session lists a plan but about one
//! a second.

use super::State;
use crate::physical::{Kept, Plan};
use crate::txn::Activity;

/// Notes `physical`, a plan not kept, of the statement `activity` runs,
/// and lists it if it is hashed.
pub(super) fn noted(st: &State, activity: &Activity, physical: &Plan) {
    if let Some(id) = activity.planned_by(|| crate::physical::plan_id(physical)) {
        listed(st, activity, id, physical);
    }
}

/// Notes `kept`, a kept plan, of the statement `activity` runs, and lists
/// it if this is its first execution in the listing now. While no tally is
/// kept, none is listed, nor taken to be.
pub(super) fn noted_kept(st: &State, activity: &Activity, kept: &Kept) {
    let id = kept.plan_id();
    activity.planned(id);
    let statements = &st.ran.statements;
    if statements.kept() > 0 && kept.unlisted(statements.plans().listing()) {
        listed(st, activity, id, kept.shown());
    }
}

/// Lists `plan`, identified by `id`, with the user `activity`'s statements
/// run as, its literals written `?`.
fn listed(st: &State, activity: &Activity, id: u64, plan: &Plan) {
    st.ran.statements.list_plan(id, || (activity.user_name(), super::explain::redacted(&plan.explain())));
}
