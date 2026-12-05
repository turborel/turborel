//! \[EXTENSION\] The plan a statement reads or changes rows by, noted in
//! its session's activity (RULES.md D2545) and listed with
//! INFORMATION_SCHEMA.STATEMENT_PLANS (RULES.md D3573). A plan not kept is
//! hashed and listed by a statement that reads the CPU clock, or that is
//! its session's first run of its text (`txn/stop/activity.rs`). A kept
//! plan is listed by its first execution in each listing, the rest reading
//! one count, so no statement of a busy session lists a plan but about one
//! a second.
//!
//! A plan made to run describes none of its operators (`physical/shown.rs`).
//! A plan listed for the first time is planned again to be shown, each
//! operator described as EXPLAIN shows it (RULES.md D3578). A plan not kept
//! is planned again from the statement's optimized plan. A kept plan holds
//! what it was made of, its statement with its slots and the values that
//! chose its paths, while plans are kept (`Described`), and is planned again
//! from that. A statement whose plan's identifier is listed already plans
//! nothing again, so it is planned again once a plan in each listing.

use super::super::State;
use crate::logical::LogicalPlan;
use crate::physical::{Described, Kept, Plan};
use crate::txn::Activity;
use crate::value::Value;

/// Notes `physical`, a plan not kept, of the statement `activity` runs,
/// and lists it if it is hashed, as `described` plans it again if it does.
pub(in crate::db) fn noted(st: &State, activity: &Activity, physical: &Plan, described: impl FnOnce() -> Option<Plan>) {
    if let Some(id) = activity.planned_by(|| crate::physical::plan_id(physical)) {
        listed(st, activity, id, || described().map_or_else(|| physical.explain(), |p| p.explain()));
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
        listed(st, activity, id, || kept.described().map_or_else(|| kept.shown().explain(), |d| d.plan(st).explain()));
    }
}

/// What plans `logical`, a query kept with its slots, again to be listed,
/// its paths chosen by `values` if given, as they were. None while no plan
/// is kept (STATEMENTS.KEPT 0).
pub(in crate::db) fn query(st: &State, logical: &LogicalPlan, values: Option<&[Value]>) -> Option<Described> {
    kept(st).then(|| {
        let (logical, values) = (logical.clone(), values.map(<[Value]>::to_vec));
        Described::new(move |now| super::described_query(now, logical.clone(), values.as_deref()))
    })
}

/// As `query`, of the object rows of a kept UPDATE or DELETE.
pub(in crate::db) fn written(st: &State, logical: &LogicalPlan, values: Option<&[Value]>) -> Option<Described> {
    kept(st).then(|| {
        let (logical, values) = (logical.clone(), values.map(<[Value]>::to_vec));
        Described::new(move |now| super::described_written(now, logical.clone(), values.as_deref()))
    })
}

/// What plans `optimized`, the optimized plan of a statement's object rows
/// planned with its values as it learns, again to be listed. None while no
/// plan is kept.
pub(in crate::db) fn rows(st: &State, optimized: LogicalPlan) -> Option<Described> {
    kept(st).then(|| Described::new(move |now| super::described_rows(now, &optimized)))
}

/// What plans `optimized`, the optimized plan of a query planned with its
/// values as it learns, again to be listed. None while no plan is kept.
pub(in crate::db) fn optimized(st: &State, optimized: LogicalPlan) -> Option<Described> {
    kept(st).then(|| Described::new(move |now| super::described_physical(now, &optimized)))
}

/// Whether plans are kept to be listed now.
fn kept(st: &State) -> bool {
    st.ran.statements.kept() > 0
}

/// Lists the plan `id`, as `shown` writes it, with the user `activity`'s
/// statements run as, its literals written `?`.
fn listed(st: &State, activity: &Activity, id: u64, shown: impl FnOnce() -> String) {
    st.ran.statements.list_plan(id, || (activity.user_name(), super::super::explain::redacted(&shown())));
}
