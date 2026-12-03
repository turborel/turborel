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
/// with no identifier still shows its scan's rows done as they are told
/// and an estimate, the plan named by none, so a plan's identifier names
/// a statement's progress and never hides it. One made with an identifier
/// shows it beside the same rows.
#[test]
fn a_plan_not_hashed_shows_its_progress_with_no_identifier() {
    let plan = scan(100);
    let unnamed = watched(&plan, 0, 7, None).unwrap();
    let Plan::SeqScan { watch, .. } = &plan else { panic!("a scan") };
    watch.counted().unwrap().add(40);
    let shown = unnamed.progress();
    assert_eq!(shown.len(), 1);
    let first = &shown[0];
    assert_eq!((first.plan, first.began, first.kind, first.rows), (None, 7, "SeqScan", Some(40)));
    assert!(first.estimated.is_some_and(|e| e > 0), "{first:?}");
    let named = watched(&scan(100), 9, 7, None).unwrap();
    assert_eq!(named.progress()[0].plan, Some(9));
}
