//! Unit tests of the probes an index join may make of a relation by the
//! columns its joins equate (RULES.md D1297, R-TEST-1).

use crate::catalog::QualifiedName;
use crate::logical::LogicalPlan;
use crate::physical::PhysicalPlanner;

/// Verifies: [DESIGN] RULES.md D1297. A table is keyed by two columns, the
/// first of one value and the second of a value a row. A join equating
/// both may probe by both together, as one probe of the whole key. That
/// probe finds a row and costs less than a probe of the first alone, which
/// finds every row.
#[test]
fn a_key_of_two_columns_is_probed_by_both_at_once() {
    let db = crate::db::Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION S CREATE TABLE P (A INTEGER NOT NULL, B INTEGER NOT NULL, Q INTEGER, PRIMARY KEY (A, B))")
        .unwrap();
    let s = db.session("S");
    let rows: Vec<String> = (1_i32..=2_000_i32).map(|b| format!("(1, {b}, {})", b % 7_i32)).collect();
    s.run(&format!("INSERT INTO P VALUES {}", rows.join(", "))).unwrap();
    s.commit().unwrap();
    db.analyze("S.P").unwrap();
    let st = db.snapshot().unwrap();
    let table = QualifiedName { auth: "S".into(), ident: "P".into() };
    let scan = LogicalPlan::Scan { table, names: vec!["A".into(), "B".into(), "Q".into()], needed: vec![0, 1, 2], located: false };
    let probes = PhysicalPlanner::new(&st).key_probes(&scan, &[(7, 0), (8, 1)]);
    let cost = |columns: &[usize]| probes.iter().find(|(c, _)| c.as_slice() == columns).map(|&(_, cost)| cost);
    let first = cost(&[7]).unwrap();
    assert!(cost(&[7, 8]).is_some_and(|both| both < first), "{probes:?}");
}
