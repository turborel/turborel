//! \[EXTENSION\] Savepoints of a transaction whose rows lie on several
//! ranges (RULES.md D3775), over the three ranges of `routed.rs`.

use super::routed::{strings, tables, three};
use crate::common::exec;

/// Verifies: [EXTENSION] RULES.md D3775. ROLLBACK TO a savepoint undoes
/// what the transaction did since on every range: a row inserted on range
/// 3 and an update on range 2, while the rows written before it stay and
/// a row written after it commits. A savepoint taken before the
/// transaction reached a range undoes there all it did. A savepoint
/// released keeps what was done since, until a ROLLBACK TO an older one,
/// and a statement failing on range 2 after it leaves the savepoints as
/// they were.
#[test]
fn a_savepoint_goes_back_on_every_range() {
    let (dbs, _ranges) = three();
    let s = dbs[0].session("APP");
    exec(&s, "SAVEPOINT FIRST").unwrap();
    exec(&s, "INSERT INTO T VALUES (50, 1), (1500, 2)").unwrap();
    exec(&s, "SAVEPOINT A").unwrap();
    exec(&s, "INSERT INTO T VALUES (7000, 3)").unwrap();
    exec(&s, "UPDATE T SET V = 99 WHERE K = 1500").unwrap();
    exec(&s, "ROLLBACK TO SAVEPOINT A").unwrap();
    exec(&s, "INSERT INTO T VALUES (1600, 4)").unwrap();
    s.commit().unwrap();
    assert_eq!(tables(&dbs), [strings(&["50,1"]), strings(&["1500,2", "1600,4"]), strings(&[])]);

    exec(&s, "SAVEPOINT B").unwrap();
    exec(&s, "INSERT INTO T VALUES (7100, 5), (60, 6)").unwrap();
    exec(&s, "ROLLBACK TO SAVEPOINT B").unwrap();
    exec(&s, "SAVEPOINT C").unwrap();
    exec(&s, "INSERT INTO T VALUES (7200, 7)").unwrap();
    exec(&s, "RELEASE SAVEPOINT C").unwrap();
    assert!(exec(&s, "INSERT INTO T VALUES (7300, 8), (1500, 9)").is_err(), "a key taken on range 2");
    exec(&s, "ROLLBACK TO SAVEPOINT B").unwrap();
    exec(&s, "INSERT INTO T VALUES (7400, 10)").unwrap();
    s.commit().unwrap();
    assert_eq!(tables(&dbs), [strings(&["50,1"]), strings(&["1500,2", "1600,4"]), strings(&["7400,10"])]);
}
