//! \[EXTENSION\] Constraints and sequence generators over the ranges of a
//! spanning database (RULES.md D3784, D3785, D3787). Three ranges are
//! databases of this process, range 1's the coordinator's, each branch
//! served on a thread over a link of channels
//! (`turborel_test_support::spans`). Range 1 holds the rows of P keyed
//! below 1000, range 2 those of P from 1000 and those of C below 1000,
//! and range 3 the rest of C, the rows of N and the entries of P's UNIQUE
//! column U, whose tags follow C's.

use std::collections::BTreeSet;
use std::sync::Arc;

use turborel::catalog::QualifiedName;
use turborel::db::Database;
use turborel::error::Code;
use turborel::log::MemoryLog;
use turborel::span::{Bounds, Interval, Ranger};
use turborel::value::{Decimal, Value};
use turborel_test_support::spans::LocalRanges;

use crate::common::{exec, rows};

/// The schema: P keyed by K with a UNIQUE column U, C whose P cascades
/// from P and whose Q is checked at commit, N whose U references P's U,
/// and the sequence generator S.
const SCHEMA: &str = "CREATE SCHEMA AUTHORIZATION APP \
    CREATE TABLE P (K INTEGER NOT NULL PRIMARY KEY, U INTEGER UNIQUE) \
    CREATE TABLE C (K INTEGER NOT NULL PRIMARY KEY, P INTEGER REFERENCES P ON DELETE CASCADE, \
                    Q INTEGER REFERENCES P DEFERRABLE INITIALLY DEFERRED) \
    CREATE TABLE N (K INTEGER NOT NULL PRIMARY KEY, U INTEGER REFERENCES P (U)) \
    CREATE SEQUENCE S";

fn name(ident: &str) -> QualifiedName {
    QualifiedName { auth: "APP".into(), ident: ident.into() }
}

fn int(n: i128) -> Value {
    Value::Exact(Decimal::new(n, 0))
}

/// A database logging to a log of its own.
fn empty() -> Database {
    let db = Database::new();
    db.set_log(Arc::new(MemoryLog::new())).unwrap();
    db
}

/// The three ranges, range 1's database given the ranger, the schema made
/// on each with the tags range 1 drew, and each told its bounds.
fn three() -> ([Database; 3], Arc<LocalRanges>) {
    let dbs = [empty(), empty(), empty()];
    let ranges = LocalRanges::new(1);
    ranges.hold(2, &dbs[1]);
    ranges.hold(3, &dbs[2]);
    let given: Arc<dyn Ranger> = Arc::<LocalRanges>::clone(&ranges);
    dbs[0].set_ranger(Some(given)).unwrap();
    dbs[0].schema(SCHEMA).unwrap();
    let tags = dbs[0].span_tags().unwrap();
    assert_eq!(tags.len(), 4, "P, C, N and the entries of P's U span the ranges");
    for db in &dbs[1..] {
        db.session("APP").set_span_tags(tags.clone()).unwrap();
        db.schema(SCHEMA).unwrap();
        assert_eq!(db.span_tags().unwrap(), tags);
    }
    let (p, c) = (dbs[0].span_key(&name("P"), &[int(1000)]).unwrap(), dbs[0].span_key(&name("C"), &[int(1000)]).unwrap());
    dbs[0].set_span_bounds(Bounds::serving(1, Interval { low: Vec::new(), high: Some(p.clone()) }, (0, 2))).unwrap();
    dbs[1].set_span_bounds(Bounds::serving(2, Interval { low: p, high: Some(c.clone()) }, (1, 3))).unwrap();
    dbs[2].set_span_bounds(Bounds::serving(3, Interval { low: c, high: None }, (2, 0))).unwrap();
    (dbs, ranges)
}

/// The rows `sql` reads in a new session of range 1, every range's.
fn read(db: &Database, sql: &str) -> Vec<String> {
    let s = db.session("APP");
    let read = rows(&s, sql).unwrap();
    s.commit().unwrap();
    read
}

/// Verifies: [EXTENSION] RULES.md D3784. A UNIQUE column of P, whose
/// columns leave out its primary key, holds over the ranges: a value P
/// holds on range 1 is refused to a row of range 2, SQLCODE -201, by its
/// entry on range 3, and to a row of range 1 updated to it; a value freed
/// by an update is taken again; an update of a row's own value keeps it;
/// and rows whose U is null are many. The entries are where their keys
/// go, and none is left of a row deleted.
#[test]
fn a_unique_key_holds_over_the_ranges() {
    let (dbs, _ranges) = three();
    let s = dbs[0].session("APP");
    exec(&s, "INSERT INTO P VALUES (1, 5), (2, 6)").unwrap();
    s.commit().unwrap();
    assert_eq!(exec(&s, "INSERT INTO P VALUES (1500, 5)").err(), Some(Code::Constraint));
    assert_eq!(exec(&s, "UPDATE P SET U = 5 WHERE K = 2").err(), Some(Code::Constraint));
    exec(&s, "UPDATE P SET U = 7 WHERE K = 1").unwrap();
    exec(&s, "INSERT INTO P VALUES (1500, 5)").unwrap();
    exec(&s, "UPDATE P SET U = U WHERE K = 2").unwrap();
    exec(&s, "INSERT INTO P VALUES (3, NULL), (1600, NULL)").unwrap();
    s.commit().unwrap();
    assert_eq!(exec(&s, "INSERT INTO P VALUES (1700, 7)").err(), Some(Code::Constraint));
    exec(&s, "DELETE FROM P WHERE K = 1500").unwrap();
    exec(&s, "INSERT INTO P VALUES (1700, 5)").unwrap();
    s.commit().unwrap();
    assert_eq!(read(&dbs[0], "SELECT K, U FROM P ORDER BY K"), ["1,7", "2,6", "3,NULL", "1600,NULL", "1700,5"]);
}

/// Verifies: [EXTENSION] RULES.md D3785. A child's row is checked against
/// its parent's key where the parent lies. A row of C on range 2 or 3
/// referencing a row of P on range 2 is taken, and one referencing no row
/// is refused, SQLCODE -201, on whichever range it would lie. A row of N
/// referencing P's UNIQUE U finds its parent through every range.
#[test]
fn an_orphan_child_is_refused_over_the_ranges() {
    let (dbs, _ranges) = three();
    let s = dbs[0].session("APP");
    exec(&s, "INSERT INTO P VALUES (1500, 5), (10, 6)").unwrap();
    exec(&s, "INSERT INTO C VALUES (10, 1500, NULL), (2000, 10, NULL)").unwrap();
    assert_eq!(exec(&s, "INSERT INTO C VALUES (11, 1600, NULL)").err(), Some(Code::Constraint));
    assert_eq!(exec(&s, "INSERT INTO C VALUES (2001, 11, NULL)").err(), Some(Code::Constraint));
    exec(&s, "INSERT INTO N VALUES (1, 5), (2, 6)").unwrap();
    assert_eq!(exec(&s, "INSERT INTO N VALUES (3, 7)").err(), Some(Code::Constraint));
    s.commit().unwrap();
    assert_eq!(read(&dbs[0], "SELECT K, P FROM C ORDER BY K"), ["10,1500", "2000,10"]);
}

/// Verifies: [EXTENSION] RULES.md D3785. A parent's delete finds its
/// children on every range: ON DELETE CASCADE deletes the rows of C on
/// ranges 2 and 3 referencing a row of P on range 1, and a row of N on
/// range 3 referencing a row's U by NO ACTION refuses its delete, SQLCODE
/// -201, the statement then undone on every range.
#[test]
fn a_parent_acts_on_its_children_over_the_ranges() {
    let (dbs, _ranges) = three();
    let s = dbs[0].session("APP");
    exec(&s, "INSERT INTO P VALUES (50, 1), (1500, 2)").unwrap();
    exec(&s, "INSERT INTO C VALUES (20, 50, NULL), (3000, 50, NULL), (3001, 1500, NULL)").unwrap();
    exec(&s, "INSERT INTO N VALUES (1, 2)").unwrap();
    s.commit().unwrap();
    exec(&s, "DELETE FROM P WHERE K = 50").unwrap();
    assert_eq!(exec(&s, "DELETE FROM P WHERE K = 1500").err(), Some(Code::Constraint));
    s.commit().unwrap();
    assert_eq!(read(&dbs[0], "SELECT K, P FROM C ORDER BY K"), ["3001,1500"]);
    assert_eq!(read(&dbs[0], "SELECT K FROM P ORDER BY K"), ["1500"]);
}

/// Verifies: [EXTENSION] RULES.md D3785. A deferred constraint is checked
/// as its transaction commits, before any branch prepares: a row of C
/// whose Q references a row of P inserted later in the transaction on
/// another range commits, and one whose parent never comes rolls back the
/// whole transaction on every range, SQLCODE -913, nothing of it kept.
#[test]
fn deferred_checks_run_before_the_branches_prepare() {
    let (dbs, _ranges) = three();
    let s = dbs[0].session("APP");
    exec(&s, "INSERT INTO C VALUES (30, NULL, 2500)").unwrap();
    exec(&s, "INSERT INTO P VALUES (2500, NULL)").unwrap();
    s.commit().unwrap();
    exec(&s, "INSERT INTO P VALUES (2600, NULL)").unwrap();
    exec(&s, "INSERT INTO C VALUES (31, NULL, 2700), (3100, NULL, 2600)").unwrap();
    assert_eq!(s.commit().err().map(|e| e.code), Some(Code::CommitFailed));
    assert_eq!(read(&dbs[0], "SELECT K, Q FROM C ORDER BY K"), ["30,2500"]);
    assert_eq!(read(&dbs[0], "SELECT K FROM P ORDER BY K"), ["2500"]);
}

/// Verifies: [EXTENSION] RULES.md D3787. Sequence generator S lives on
/// one range, and NEXT VALUE FOR on range 1 and on range 2, each running
/// its own statements as a coordinator, draws values in blocks the
/// generator's range gives, so no value is given twice whichever range
/// asks.
#[test]
fn sequence_values_are_given_once_over_the_ranges() {
    let (dbs, _ranges) = three();
    let second = LocalRanges::new(2);
    second.hold(1, &dbs[0]);
    second.hold(3, &dbs[2]);
    let given: Arc<dyn Ranger> = second;
    dbs[1].set_ranger(Some(given)).unwrap();
    let s = dbs[0].session("APP");
    exec(&s, "INSERT INTO P VALUES (1, NULL), (1001, NULL)").unwrap();
    s.commit().unwrap();
    let mut drawn = Vec::new();
    for round in 0..40 {
        let (db, key) = if round % 2 == 0 { (&dbs[0], 1) } else { (&dbs[1], 1001) };
        drawn.extend(read(db, &format!("SELECT NEXT VALUE FOR S FROM P WHERE K = {key}")));
    }
    let distinct: BTreeSet<&String> = drawn.iter().collect();
    assert_eq!((drawn.len(), distinct.len()), (40, 40), "{drawn:?}");
}
