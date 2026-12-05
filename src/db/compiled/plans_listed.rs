//! \[EXTENSION\] The plan a statement reads or changes rows by, noted in
//! its session's activity (RULES.md D2545) and listed with
//! INFORMATION_SCHEMA.STATEMENT_PLANS (RULES.md D3573). A plan not kept is
//! hashed and listed only by a statement that reads the CPU clock. A kept
//! plan is listed by its first execution in each listing, the rest reading
//! one count, so no statement of a busy session lists a plan but about one
//! a second.
//!
//! A plan made to run describes none of its operators (`physical/shown.rs`).
//! A plan listed for the first time is planned again from the statement's
//! optimized plan, to be shown, each operator described as EXPLAIN shows
//! it. A kept plan holds no optimized plan, so its text is its operators
//! with their tables, indexes and estimates, as kept.

use super::super::State;
use crate::logical::LogicalPlan;
use crate::physical::{Kept, Plan};
use crate::txn::Activity;

/// Notes `physical`, a plan not kept, of the statement `activity` runs,
/// and lists it if it is hashed, described from `optimized` if given.
pub(in crate::db) fn noted(st: &State, activity: &Activity, (physical, optimized): (&Plan, Option<&LogicalPlan>)) {
    if let Some(id) = activity.planned_by(|| crate::physical::plan_id(physical)) {
        listed(st, activity, id, || match optimized {
            Some(optimized) => super::described_physical(st, optimized).explain(),
            None => physical.explain(),
        });
    }
}

/// Notes `kept`, a kept plan, of the statement `activity` runs, and lists
/// it if this is its first execution in the listing now. While no tally is
/// kept, none is listed, nor taken to be.
pub(in crate::db) fn noted_kept(st: &State, activity: &Activity, kept: &Kept) {
    let id = kept.plan_id();
    activity.planned(id);
    let statements = &st.ran.statements;
    if statements.kept() > 0 && kept.unlisted(statements.plans().listing()) {
        listed(st, activity, id, || kept.shown().explain());
    }
}

/// Lists the plan `id`, as `shown` writes it, with the user `activity`'s
/// statements run as, its literals written `?`.
fn listed(st: &State, activity: &Activity, id: u64, shown: impl FnOnce() -> String) {
    st.ran.statements.list_plan(id, || (activity.user_name(), super::super::explain::redacted(&shown())));
}
