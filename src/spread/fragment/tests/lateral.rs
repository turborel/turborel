//! A lateral step in a part's bytes (RULES.md D1605, R-TEST-1). Its
//! slots' expressions, its query's plan with its row slots, an index
//! scan's probe slots, sorts, limits and groupings are read back as
//! written, on a member with no subquery to gather by. What a member
//! cannot run alone keeps the part home.

use std::sync::Arc;

use super::{cuts, database, found, planned};
use crate::logical::{Lateral, Unnest};
use crate::physical::Plan;
use crate::spread::fragment::{decode, encode};

/// The lateral step of `plan`.
fn step(plan: &Plan) -> Plan {
    found(plan, &|p| matches!(p, Plan::Unnest(_))).expect("a lateral step")
}

/// Its step and query, of a lateral step `plan`.
fn parts(plan: &Plan) -> (&Unnest<Plan>, &Lateral) {
    let Plan::Unnest(u) = plan else { panic!("no step: {plan:?}") };
    (u, u.lateral.as_deref().expect("planned once"))
}

/// Verifies: [DESIGN] RULES.md D1605, D1509. A lateral step probing an
/// index and limiting its rows, one grouping them, and one ordering a
/// scan's rows by an outer value, is read back with its query's plan and
/// slots as written, its input and names too, gathered by none, and its
/// cuts.
#[test]
fn a_lateral_step_is_read_back() {
    let (_db, a) = database();
    for sql in [
        "SELECT T.K, X.V FROM T, LATERAL (SELECT V FROM U WHERE U.K = T.K ORDER BY V DESC FETCH FIRST 1 ROW ONLY) AS X",
        "SELECT T.K, X.C FROM T, LATERAL (SELECT COUNT(*), MAX(V) FROM U WHERE U.K = T.N) AS X (C, M)",
        "SELECT T.K, X.V FROM T, LATERAL (SELECT V FROM U WHERE U.K + T.N > 2 ORDER BY V) AS X",
    ] {
        let (st, plan) = planned(&a, sql);
        let plan = step(&plan);
        let bytes = encode(&plan, &st, &cuts()).unwrap_or_else(|| panic!("a member runs it: {sql}"));
        let read = decode(&bytes, &st).unwrap();
        let ((u, lateral), (v, back)) = (parts(&plan), parts(&read.plan));
        assert_eq!(format!("{:?}", back.inner), format!("{:?}", lateral.inner), "{sql}");
        assert_eq!(format!("{:?}", back.slots), format!("{:?}", lateral.slots), "{sql}");
        assert_eq!((back.width, back.keyed, back.cost, back.rows), (lateral.width, lateral.keyed, lateral.cost, lateral.rows));
        assert_eq!(format!("{:?}", v.input), format!("{:?}", u.input), "{sql}");
        assert_eq!((&v.names, &v.spread, v.ordinality), (&u.names, &u.spread, u.ordinality));
        assert!(back.gathered.is_none() && v.collections.is_empty(), "a member gathers alone");
        assert_eq!(read.cuts, cuts());
    }
}

/// Verifies: [DESIGN] RULES.md D1605, D1509. MC/DC of a lateral step a
/// member runs. Its query's grouping of a plain set function goes; of a
/// DISTINCT one, of a group made before its rows, and a collection
/// derived table not planned once, each alone, keep the part home.
#[test]
fn what_a_member_cannot_run_of_a_lateral_step_keeps_the_part_home() {
    let (_db, a) = database();
    let (st, plan) = planned(&a, "SELECT T.K, X.C FROM T, LATERAL (SELECT COUNT(V) FROM U WHERE U.K = T.N) AS X (C)");
    let plan = step(&plan);
    assert!(encode(&plan, &st, &[]).is_some(), "a plain grouping goes");
    let (u, lateral) = parts(&plan);
    let changed = |change: &dyn Fn(&mut Plan)| {
        let mut inner = lateral.inner.clone();
        if let Some(group) = grouping(&mut inner) {
            change(group);
        }
        let again = Lateral { inner, slots: lateral.slots.clone(), gathered: None, ..*lateral };
        let mut step = u.with_input(Clone::clone);
        step.lateral = Some(Arc::new(again));
        Plan::Unnest(Box::new(step))
    };
    assert!(encode(&changed(&|_| {}), &st, &[]).is_some(), "unchanged, it goes");
    let distinct = changed(&|p| {
        if let Plan::Aggregate { aggs, .. } = p {
            for agg in aggs.iter_mut() {
                agg.distinct = true;
            }
        }
    });
    assert!(encode(&distinct, &st, &[]).is_none(), "a DISTINCT set function");
    let seeded = changed(&|p| {
        if let Plan::Aggregate { seeds, .. } = p {
            seeds.push(Vec::new());
        }
    });
    assert!(encode(&seeded, &st, &[]).is_none(), "a group made before its rows");
    let mut unplanned = u.with_input(Clone::clone);
    unplanned.lateral = None;
    assert!(encode(&Plan::Unnest(Box::new(unplanned)), &st, &[]).is_none(), "no query planned once");
}

/// The grouping of a lateral query's plan `plan`.
fn grouping(plan: &mut Plan) -> Option<&mut Plan> {
    if let Plan::Aggregate { .. } = plan {
        return Some(plan);
    }
    if let Plan::Project { input, .. } | Plan::Filter { input, .. } = plan { grouping(input) } else { None }
}
