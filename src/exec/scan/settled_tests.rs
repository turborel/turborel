//! Unit tests that a covering scan makes no row of an entry its search
//! copied before collection took it back, though the row's zone was
//! settled visible to every reader meanwhile (RULES.md D34, R-TEST-1,
//! R-TEST-7).

use std::sync::Arc;

use crate::catalog::QualifiedName;
use crate::db::Database;
use crate::error::Result;
use crate::exec::execute;
use crate::physical::PhysicalPlanner;
use crate::storage::{Row, TableStorage};
use crate::threads::JobPolicy;
use crate::txn::NO_TRANSACTION;

/// The rows of `S.T`, K from 0 with Q its last two digits.
const ROWS: i32 = 3_000;

/// The rows the scan gives, Q below 3, once those whose K is a multiple
/// of 3 have Q made 42.
fn left() -> usize {
    (0_i32..ROWS).filter(|k| k % 100_i32 < 3_i32 && k % 3_i32 != 0_i32).count()
}

/// Whether some row of `storage` is visible to every reader now.
fn settled(storage: &dyn TableStorage) -> bool {
    (0..2_u64.saturating_mul(u64::try_from(ROWS).unwrap_or(0))).any(|id| storage.visible_to_all(id, storage.visible_mark()))
}

/// Verifies: [DESIGN] RULES.md D34. A covering scan of an index by Q, its
/// table's zone settled visible, then a third of its rows' Q changed, is
/// read a few rows, so its search copies a leaf whole. Collection then
/// takes back the entries of the versions superseded and the zone is
/// settled visible again. The rest of the scan reads the rows of the
/// entries it copied before, and gives no row of one taken back, so it
/// gives the rows a scan begun now gives. A regression test (R-TEST-7),
/// it fails if the scan takes the zone's settling after it began for one
/// before, as it made a row of each such entry's key.
#[test]
fn a_covering_scan_makes_no_row_of_an_entry_taken_back_since_it_began() {
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION S CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, Q INTEGER)").unwrap();
    let s = db.session("S");
    let values: Vec<String> = (0_i32..ROWS).map(|k| format!("({k}, {})", k % 100_i32)).collect();
    s.run(&format!("INSERT INTO T VALUES {}", values.join(", "))).unwrap();
    s.commit().unwrap();
    db.create_index("T_Q", "S.T", &["Q"], crate::index::BTREE_METHOD).unwrap();
    db.analyze("S.T").unwrap();
    let sql = "SELECT Q FROM T WHERE Q < 3";
    let scan = || {
        let (st, optimized) = s.optimized(sql).unwrap();
        let plan = PhysicalPlanner::new(&st).plan(&optimized);
        assert!(format!("{plan:?}").contains("covering: true"), "a covering index scan: {plan:?}");
        execute(plan, &st, NO_TRANSACTION)
    };
    assert_eq!(scan().count(), 90);
    db.maintain().unwrap();
    let table = QualifiedName { auth: "S".into(), ident: "T".into() };
    let storage = Arc::clone(db.snapshot().unwrap().storage_of(&table).unwrap());
    assert!(settled(&*storage), "settled visible");
    s.run("UPDATE T SET Q = 42 WHERE MOD(K, 3) = 0").unwrap();
    s.commit().unwrap();
    assert!(storage.uncollected() && !settled(&*storage), "the versions superseded await collection");
    let mut rows = scan();
    let first: Vec<Row> = rows.by_ref().take(5).collect::<Result<Vec<Row>>>().unwrap();
    db.maintain().unwrap();
    assert!(!storage.uncollected() && settled(&*storage), "collected, and settled visible again");
    let rest = rows.collect::<Result<Vec<Row>>>().unwrap();
    assert_eq!(first.len() + rest.len(), left(), "no row of an entry taken back");
    assert_eq!(scan().count(), left());
}
