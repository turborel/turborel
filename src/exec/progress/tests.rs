use super::*;
use crate::catalog::QualifiedName;

/// The scan of table T of schema A, estimated at `rows` rows.
fn scan(rows: usize) -> Plan {
    let table = QualifiedName { auth: "A".into(), ident: "T".into() };
    Plan::SeqScan {
        watch: Watch::default(),
        table,
        columns: vec![0],
        rows,
        cost: 0.0_f64,
        order: Vec::new(),
        backward: false,
        most: None,
        located: false,
    }
}

/// Verifies: [EXTENSION] RULES.md D2641, D2545. A list of progress made
/// with no identifier noted names its plan by the identifier the walk
/// that gives its nodes their counts makes, the plan's own, so every
/// statement's progress is named. Each node that counts is given its own
/// count, numbered in the identifier's order, and shows its rows done as
/// they are told and an estimate. One made with an identifier noted shows
/// it beside the same rows.
#[test]
fn a_plan_not_hashed_is_named_by_the_walk_that_counts_it() {
    let plan = Plan::Sort { watch: Watch::default(), keys: Vec::new(), detail: String::new(), input: Box::new(scan(100)), most: None };
    let unnamed = watched(&plan, 0, || 7, None).unwrap();
    let Plan::Sort { input, watch: sorting, .. } = &plan else { panic!("a sort") };
    let Plan::SeqScan { watch, .. } = &**input else { panic!("a scan") };
    watch.counted().unwrap().add(40);
    sorting.counted().unwrap().add(3);
    let shown = unnamed.progress();
    let id = crate::physical::plan_id(&plan);
    let rows: Vec<_> = shown.iter().map(|p| (p.plan, p.began, p.node, p.kind, p.rows)).collect();
    assert_eq!(rows, [(Some(id), 7, 0, "Sort", Some(3)), (Some(id), 7, 1, "SeqScan", Some(40))]);
    assert!(shown.iter().all(|p| p.estimated.is_some_and(|e| e > 0)), "{shown:?}");
    let named = watched(&scan(100), 9, || 7, None).unwrap();
    assert_eq!(named.progress()[0].plan, Some(9));
}
