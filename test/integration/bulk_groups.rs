//! \[EXTENSION\] A load into the column store is written straight as frozen
//! groups (RULES.md D533). It is seen by its transaction alone until it
//! commits, then by each snapshot taken after. It is undone by a
//! statement's failure, a savepoint and a rollback. It is recovered after a
//! crash, a checkpoint having stored its groups while it was open, as if
//! written through the tree.

use turborel::db::{Database, Opened, Session};
use turborel::error::Code;
use turborel::params::Load;
use turborel::threads::JobPolicy;
use turborel::value::{Decimal, Value};

use crate::common::{Scratch, count, reopened_after_crash, rows};

/// The rows of a load.
const ROWS: i64 = 12_000;

/// The schema S with T, of the column store in groups of 4096 rows, of a
/// key, a value scrambled, and a column with a CHECK.
const SCHEMA: &str = "CREATE SCHEMA AUTHORIZATION S CREATE TABLE T (K INTEGER PRIMARY KEY, A INTEGER NOT NULL, \
                      C INTEGER CHECK (C >= 0)) USING columnstore WITH (COLUMNSTORE.GROUP_ROWS = 4096, COLUMNSTORE.LOAD = 'GROUPS')";

/// A database of `SCHEMA`, its background work done only when asked.
fn database() -> Database {
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.schema(SCHEMA).unwrap();
    db
}

/// `n` as an exact numeric value.
fn int(n: i64) -> Value {
    Value::Exact(Decimal::new(i128::from(n), 0))
}

/// T's rows `from..to`, as a copy gives an INSERT's parameters.
fn given(from: i64, to: i64) -> Vec<Vec<Value>> {
    (from..to).map(|k| vec![int(k), int((k * 7919) % 101), int(k % 37)]).collect()
}

/// Inserts T's rows `from..to` in one INSERT, a load if 4096 or more.
fn inserted(s: &Session, (from, to): (i64, i64)) {
    let rows: Vec<String> = (from..to).map(|k| format!("({k}, {}, {})", (k * 7919) % 101, k % 37)).collect();
    s.run(&format!("INSERT INTO T VALUES {}", rows.join(", "))).unwrap();
}

/// What a session finds of T, its rows by a scan and by its key, and the
/// sums of A and C.
fn found(s: &Session) -> (usize, usize, Vec<String>) {
    (count(s, "SELECT K FROM T"), count(s, "SELECT K FROM T WHERE K = 5"), rows(s, "SELECT SUM(A), SUM(C) FROM T").unwrap())
}

/// Whether every row of T is in a group, none of its columns' values in
/// its tree's rows (COLUMN_STORAGE, RULES.md D1165).
fn all_frozen(s: &Session) -> bool {
    let sql = "SELECT COUNT(*) FROM INFORMATION_SCHEMA.COLUMN_STORAGE WHERE TABLE_NAME = 'T' AND ENCODING = 'ROW'";
    rows(s, sql).unwrap() == ["0"]
}

/// Verifies: [X3.135-1986 §4.16, §8.7 GR1c]; [EXTENSION] RULES.md D533.
/// A load into an empty table of the column store goes straight to its
/// groups, none of its rows through the tree. Its transaction sees every
/// row, by a scan and by its key. Another sees none until the load
/// commits, nor after while its REPEATABLE READ snapshot is from before,
/// though a READ COMMITTED statement after does. Then each sees what rows
/// written one statement at a time give, and changes them alike.
#[test]
fn a_load_goes_straight_to_groups_its_transaction_alone_sees() {
    let db = database();
    let (s, reader, each) = (db.session("S"), db.session("S"), db.session("S"));
    reader.run("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ").unwrap();
    assert_eq!(found(&reader).0, 0);
    assert_eq!(found(&each).0, 0);
    inserted(&s, (0, ROWS));
    let alone = database();
    let one = alone.session("S");
    for first in (0..ROWS).step_by(1000) {
        inserted(&one, (first, first + 1000));
    }
    one.commit().unwrap();
    assert_eq!(found(&s), found(&one), "its own rows seen");
    assert_eq!(found(&reader), (0, 0, vec!["NULL,NULL".to_owned()]), "none of an open load's rows");
    assert_eq!(found(&each).0, 0, "none, read committed");
    s.commit().unwrap();
    assert_eq!(found(&reader).0, 0, "a snapshot from before the commit");
    assert_eq!(found(&each), found(&one), "a statement's snapshot after it");
    reader.commit().unwrap();
    assert_eq!(found(&reader), found(&one), "seen once committed");
    assert!(all_frozen(&reader), "no row through the tree");
    db.maintain().unwrap();
    assert_eq!(found(&reader), found(&one), "its groups settled");
    s.run("UPDATE T SET A = A + 1 WHERE K < 10").unwrap();
    s.run("DELETE FROM T WHERE K >= 11000").unwrap();
    one.run("UPDATE T SET A = A + 1 WHERE K < 10").unwrap();
    one.run("DELETE FROM T WHERE K >= 11000").unwrap();
    assert_eq!(found(&s), found(&one), "changed as any frozen row");
}

/// Verifies: [X3.135-1986 §7.3 GR3b i, §8.9]; [ISO/IEC 9075:1992 §14.2,
/// §14.3]; [EXTENSION] RULES.md D533. The groups of a load are undone by a
/// savepoint rolled back, by a statement of the load failing, the groups
/// of its executions before kept, and by a rollback. A load after loads
/// again, and tells a copy the rows of a group, so its executions make
/// whole ones.
#[test]
fn the_groups_of_a_load_are_undone_with_it() {
    let db = database();
    let s = db.session("S");
    s.run("SAVEPOINT P").unwrap();
    inserted(&s, (0, 5000));
    s.run("ROLLBACK TO SAVEPOINT P").unwrap();
    assert_eq!(found(&s).0, 0, "a savepoint rolled back");
    let p = s.prepare("INSERT INTO T (K, A, C) VALUES (?, ?, ?)").unwrap();
    s.execute_prepared_rows(&p, &given(0, 4096), Load::Going).unwrap();
    let mut broken = given(4096, 5000);
    broken.push(vec![int(5000), int(1), int(-1)]);
    assert_eq!(s.execute_prepared_rows(&p, &broken, Load::Going).map_err(|e| e.code), Err(Code::Constraint));
    assert_eq!(found(&s).0, 4096, "the failed execution undone alone");
    s.rollback().unwrap();
    assert_eq!(found(&s).0, 0, "a rollback");
    assert_eq!(s.load_rows(), None, "no load under way");
    s.execute_prepared_rows(&p, &given(0, ROWS), Load::Going).unwrap();
    assert_eq!(s.load_rows(), Some(4096), "a copy's executions take a group's rows");
    s.execute_prepared_rows(&p, &[], Load::Ending).unwrap();
    assert_eq!(s.load_rows(), None, "ended");
    s.commit().unwrap();
    assert_eq!(found(&s).0, usize::try_from(ROWS).unwrap());
    assert!(all_frozen(&s), "no row through the tree");
}

/// Verifies: [EXTENSION] RULES.md D533, D1147. A load into a table of the
/// column store with a key that leaves COLUMNSTORE.LOAD unset goes through
/// its tree, no group written, a copy told no group's rows. Set to GROUPS
/// in place, the next load goes straight to groups.
#[test]
fn a_load_goes_through_the_tree_unless_asked() {
    let tree = || {
        let db = Database::new();
        db.set_job_policy(JobPolicy::Manual).unwrap();
        db.schema(&SCHEMA.replace(", COLUMNSTORE.LOAD = 'GROUPS'", "")).unwrap();
        db
    };
    let db = tree();
    let s = db.session("S");
    let p = s.prepare("INSERT INTO T (K, A, C) VALUES (?, ?, ?)").unwrap();
    s.execute_prepared_rows(&p, &given(0, 5000), Load::Going).unwrap();
    assert_eq!(s.load_rows(), None, "no group's rows told");
    s.execute_prepared_rows(&p, &[], Load::Ending).unwrap();
    s.commit().unwrap();
    assert_eq!(found(&s).0, 5000);
    assert!(!all_frozen(&s), "its rows in the tree");
    let asked = tree();
    let a = asked.session("S");
    a.run("ALTER TABLE T SET (COLUMNSTORE.LOAD = 'GROUPS')").unwrap();
    a.commit().unwrap();
    inserted(&a, (0, 5000));
    a.commit().unwrap();
    assert_eq!(found(&a).0, 5000);
    assert!(all_frozen(&a), "straight to groups once asked");
}

/// The bytes of T as TABLE_STATISTICS shows them.
fn bytes(s: &Session) -> Vec<String> {
    rows(s, "SELECT ROW_COUNT, BYTES FROM INFORMATION_SCHEMA.TABLE_STATISTICS WHERE TABLE_NAME = 'T'").unwrap()
}

/// Verifies: [DESIGN] RULES.md D25, D533. A database crashed with a load
/// committed, then another open whose groups a checkpoint stored, is
/// recovered without a row of the open load or its groups, its bytes as
/// the committed load left them. One whose second load committed after
/// the checkpoint, before the crash, is recovered with both. One whose
/// second load committed before the checkpoint keeps both too.
#[test]
fn a_checkpoint_during_an_open_load_recovers_without_it() {
    for second in ["open", "committed after", "committed before"] {
        let scratch = Scratch::new("bulk-groups-crash");
        let dir = scratch.path("db");
        let (crashed, _) = reopened_after_crash(&dir);
        crashed.schema(SCHEMA).unwrap();
        let s = crashed.session("S");
        let p = s.prepare("INSERT INTO T (K, A, C) VALUES (?, ?, ?)").unwrap();
        s.execute_prepared_rows(&p, &given(0, 6000), Load::Ending).unwrap();
        s.commit().unwrap();
        crashed.checkpoint().unwrap();
        let first = bytes(&s);
        s.execute_prepared_rows(&p, &given(6000, ROWS), Load::Going).unwrap();
        if second == "committed before" {
            s.commit().unwrap();
        }
        crashed.checkpoint().unwrap();
        if second == "committed after" {
            s.commit().unwrap();
        }
        let (db, opened) = reopened_after_crash(&dir);
        assert!(matches!(opened, Opened::Recovered(_)), "{second}: {opened:?}");
        let r = db.session("S");
        let expected = if second == "open" { 6000 } else { usize::try_from(ROWS).unwrap() };
        assert_eq!(
            (count(&r, "SELECT K FROM T"), count(&r, "SELECT K FROM T WHERE K = 7000")),
            (expected, usize::from(expected > 6000)),
            "{second}"
        );
        if second == "open" {
            assert_eq!(bytes(&r), first, "the open load's groups gone");
        }
        r.execute_prepared_rows(&r.prepare("INSERT INTO T (K, A, C) VALUES (?, ?, ?)").unwrap(), &given(20_000, 20_010), Load::Ending)
            .unwrap();
        drop((db, s, crashed));
    }
}

/// Verifies: [DESIGN] RULES.md D1142, loads at once. Two copies into T,
/// their executions taking turns, each write their own groups, the second
/// waiting for no lock of the first. One rolled back takes out its groups
/// alone, and a third goes on beside the first. Once both commit every row
/// is in a group, none through the tree, read by a scan and by its key.
/// After a checkpoint and a crash the groups are recovered, their ranges
/// of row ids apart.
///
/// Regression test (R-TEST-7). Without the fix a load into groups took the
/// table's lock alone, and the second copy was refused past
/// LOCKS.TIMEOUT_MS, or the second's rows went to the tree.
#[test]
fn loads_at_once_each_write_their_own_groups() {
    let scratch = Scratch::new("bulk-groups-together");
    let dir = scratch.path("db");
    let (db, _) = reopened_after_crash(&dir);
    db.schema(SCHEMA).unwrap();
    let [first, second, third] = [db.session("S"), db.session("S"), db.session("S")];
    let insert = "INSERT INTO T (K, A, C) VALUES (?, ?, ?)";
    let (p1, p2, p3) = (first.prepare(insert).unwrap(), second.prepare(insert).unwrap(), third.prepare(insert).unwrap());
    for session in [&second, &third] {
        session.run("SET LOCKS.TIMEOUT_MS = 200").unwrap();
    }
    for (n, start) in (0..ROWS).step_by(4096).enumerate() {
        let (session, prepared) = if n % 2 == 0 { (&first, &p1) } else { (&second, &p2) };
        session.execute_prepared_rows(prepared, &given(start, (start + 4096).min(ROWS)), Load::Going).unwrap();
    }
    second.rollback().unwrap();
    third.execute_prepared_rows(&p3, &given(ROWS, ROWS + 8192), Load::Going).unwrap();
    first.execute_prepared_rows(&p1, &[], Load::Ending).unwrap();
    third.execute_prepared_rows(&p3, &[], Load::Ending).unwrap();
    first.commit().unwrap();
    third.commit().unwrap();
    // The first took the first and third batches, 7904 rows. The second's were undone. The third took 8192.
    assert_eq!((count(&first, "SELECT K FROM T"), count(&first, "SELECT K FROM T WHERE K = 9000")), (16_096, 1));
    assert_eq!(count(&first, "SELECT K FROM T WHERE K = 5000"), 0, "the second's rows undone with it");
    assert!(all_frozen(&first), "no row through the tree");
    db.checkpoint().unwrap();
    drop((first, second, third, db));
    let (again, opened) = reopened_after_crash(&dir);
    assert!(matches!(opened, Opened::Recovered(_)), "{opened:?}");
    let r = again.session("S");
    assert_eq!(count(&r, "SELECT K FROM T"), 16_096, "recovered, the groups' ranges apart");
    assert!(all_frozen(&r));
}

/// Verifies: [EXTENSION] RULES.md D533, D1147. Of a table of the column
/// store that qualifies for extents (no index, no constraint but NOT NULL,
/// no large object), a load that names no place goes straight to groups.
/// A single row's INSERT and a few rows' go to its tree, as does a load
/// into one that sets COLUMNSTORE.LOAD to TREE, or one with a key.
#[test]
fn a_load_into_a_table_that_qualifies_goes_to_groups_by_default() {
    let table = |with: &str| {
        let db = Database::new();
        db.set_job_policy(JobPolicy::Manual).unwrap();
        db.schema(&format!(
            "CREATE SCHEMA AUTHORIZATION S CREATE TABLE T (K INTEGER NOT NULL, A INTEGER NOT NULL, C INTEGER) \
             USING columnstore WITH (COLUMNSTORE.GROUP_ROWS = 4096{with})"
        ))
        .unwrap();
        db
    };
    let loaded = |db: &Database| {
        let s = db.session("S");
        let p = s.prepare("INSERT INTO T (K, A, C) VALUES (?, ?, ?)").unwrap();
        s.execute_prepared_rows(&p, &given(0, 5000), Load::Going).unwrap();
        s.execute_prepared_rows(&p, &[], Load::Ending).unwrap();
        s.commit().unwrap();
        assert_eq!(found(&s).0, 5000);
        all_frozen(&s)
    };
    assert!(loaded(&table("")), "straight to groups by default");
    assert!(!loaded(&table(", COLUMNSTORE.LOAD = 'TREE'")), "through the tree when asked");
    let small = table("");
    let s = small.session("S");
    s.run("INSERT INTO T VALUES (1, 2, 3)").unwrap();
    inserted(&s, (2, 12));
    s.commit().unwrap();
    assert_eq!(found(&s).0, 11);
    assert!(!all_frozen(&s), "a row's INSERT and a few rows' go to the tree");
    let keyed = Database::new();
    keyed.set_job_policy(JobPolicy::Manual).unwrap();
    keyed.schema(&SCHEMA.replace(", COLUMNSTORE.LOAD = 'GROUPS'", "")).unwrap();
    assert!(!loaded(&keyed), "a table with a key loads through its tree");
}
