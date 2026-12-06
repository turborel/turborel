//! \[EXTENSION\] A transaction with branches on other ranges, run by the
//! node of its own range, its coordinator (RULES.md D3773). The ranges
//! are databases of this process, each branch served on a thread over a
//! link of channels (`turborel_test_support::spans`).

use std::sync::Arc;

use turborel::catalog::QualifiedName;
use turborel::db::Database;
use turborel::error::Code;
use turborel::log::MemoryLog;
use turborel::span::Ranger;
use turborel::span::wire::{Change, Message};
use turborel::value::{Decimal, Value};
use turborel_test_support::spans::LocalRanges;

use crate::common::{exec, rows};

fn int(n: i128) -> Value {
    Value::Exact(Decimal::new(n, 0))
}

/// A database with schema APP and T (K, V) keyed by K, empty.
fn database() -> Database {
    let db = Database::new();
    db.set_log(Arc::new(MemoryLog::new())).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, V INTEGER)").unwrap();
    db
}

/// T's rows as a new session of `db` reads them.
fn table(db: &Database) -> Vec<String> {
    rows(&db.session("APP"), "SELECT K, V FROM T ORDER BY K").unwrap()
}

/// Ranges 1 and 2, range 1's database given the ranger.
fn ranges() -> (Database, Database, Arc<LocalRanges>) {
    let (one, two) = (database(), database());
    let ranges = LocalRanges::new(1);
    ranges.hold(2, &two);
    let ranger: Arc<dyn Ranger> = Arc::<LocalRanges>::clone(&ranges);
    one.set_ranger(Some(ranger)).unwrap();
    (one, two, ranges)
}

/// A write of row (`k`, `v`) of T.
fn insert(k: i128, v: i128) -> Message {
    let t = QualifiedName { auth: "APP".into(), ident: "T".into() };
    Message::Write(t, vec![Change::Insert(vec![int(k), int(v)])])
}

/// Verifies: [EXTENSION] RULES.md D3773, D3777. A transaction that wrote
/// on its own range and through its branch on another commits on both,
/// every branch prepared first and then committed at one global
/// timestamp, which each range notes, and none left prepared. One rolled
/// back leaves neither range changed.
#[test]
fn a_transaction_commits_and_rolls_back_with_its_branches() {
    let (one, two, _ranges) = ranges();
    let s = one.session("APP");
    exec(&s, "INSERT INTO T VALUES (1, 10)").unwrap();
    assert!(matches!(s.ask_branch(2, &insert(2, 20)).unwrap().last, Message::Done(1)));
    assert_eq!(table(&two), Vec::<String>::new(), "nothing shows before the commit");
    s.commit().unwrap();
    assert_eq!((table(&one), table(&two)), (vec!["1,10".to_owned()], vec!["2,20".to_owned()]));
    assert_eq!(one.greatest_global(), two.greatest_global(), "one global timestamp");
    assert!(one.greatest_global() > 0);
    assert_eq!((one.prepared_branches(), two.prepared_branches()), (vec![], vec![]));

    exec(&s, "INSERT INTO T VALUES (3, 30)").unwrap();
    assert!(matches!(s.ask_branch(2, &insert(4, 40)).unwrap().last, Message::Done(1)));
    s.rollback().unwrap();
    assert_eq!((table(&one), table(&two)), (vec!["1,10".to_owned()], vec!["2,20".to_owned()]));
}

/// Verifies: [EXTENSION] RULES.md D3773. A branch's refusal is the
/// session's error, SQLCODE -201 for a key taken, and the transaction
/// goes on. A database given no ranger refuses a branch, SQLCODE -910.
/// A transaction whose links are all lost before its commit is rolled
/// back on every range, its commit refused with SQLCODE -919.
#[test]
fn a_branch_refused_or_lost_is_the_transactions() {
    let (one, two, ranges) = ranges();
    let s = one.session("APP");
    assert!(matches!(s.ask_branch(2, &insert(5, 50)).unwrap().last, Message::Done(1)));
    let taken = s.ask_branch(2, &insert(5, 0)).err().map(|e| e.code);
    assert_eq!(taken, Some(Code::Constraint));
    exec(&s, "INSERT INTO T VALUES (6, 60)").unwrap();
    for ended in ranges.lose_links() {
        ended.unwrap();
    }
    assert_eq!(s.commit().err().map(|e| e.code), Some(Code::Connection));
    assert_eq!((table(&one), table(&two)), (Vec::<String>::new(), Vec::<String>::new()));
    let alone = database().session("APP");
    assert_eq!(alone.ask_branch(2, &insert(7, 70)).err().map(|e| e.code), Some(Code::Api));
}
