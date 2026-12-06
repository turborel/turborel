//! \[EXTENSION\] Rows written on the ranges their keys go to (RULES.md
//! D3772, D3775). Three ranges are databases of this process, range 1's
//! the coordinator's, each branch served on a thread over a link of
//! channels (`turborel_test_support::spans`). Range 1 holds the keys of T
//! below 1000, range 2 those from 1000 below 5000, and range 3 the rest.

use std::sync::Arc;

use turborel::catalog::QualifiedName;
use turborel::db::Database;
use turborel::error::Code;
use turborel::log::record::{Change as Logged, Record};
use turborel::log::{Log, Lsn, MemoryLog};
use turborel::span::remote::INSERTED;
use turborel::span::wire::{Change, Message};
use turborel::span::{Bounds, Interval, Ranger};
use turborel::value::types::TypeRegistry;
use turborel::value::{Decimal, Value};
use turborel_test_support::spans::LocalRanges;

use crate::common::{exec, rows};

/// The schema of T.
const SCHEMA: &str = "CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, V INTEGER)";

pub(super) fn int(n: i128) -> Value {
    Value::Exact(Decimal::new(n, 0))
}

fn t() -> QualifiedName {
    QualifiedName { auth: "APP".into(), ident: "T".into() }
}

/// A database with `log`, and nothing in it.
fn empty(log: Arc<MemoryLog>) -> Database {
    let db = Database::new();
    db.set_log(log).unwrap();
    db
}

/// T's rows as a new session of `db` reads them on its own range.
pub(super) fn table(db: &Database) -> Vec<String> {
    rows(&db.session("APP"), "SELECT K, V FROM T ORDER BY K").unwrap()
}

/// The three ranges, range 1's database given the ranger and T made on
/// each with the tag range 1 drew, and each told its bounds.
pub(super) fn three() -> ([Database; 3], Arc<LocalRanges>) {
    three_with(Arc::new(MemoryLog::new()))
}

/// `three`'s ranges, range 1's database logging to `log`.
fn three_with(log: Arc<MemoryLog>) -> ([Database; 3], Arc<LocalRanges>) {
    let dbs = [empty(log), empty(Arc::new(MemoryLog::new())), empty(Arc::new(MemoryLog::new()))];
    let ranges = LocalRanges::new(1);
    ranges.hold(2, &dbs[1]);
    ranges.hold(3, &dbs[2]);
    let given: Arc<dyn Ranger> = Arc::<LocalRanges>::clone(&ranges);
    dbs[0].set_ranger(Some(given)).unwrap();
    dbs[0].schema(SCHEMA).unwrap();
    let tag = dbs[0].span_tag(&t()).unwrap().unwrap();
    for db in &dbs[1..] {
        db.session("APP").set_span_tags(vec![(t(), tag)]).unwrap();
        db.schema(SCHEMA).unwrap();
    }
    let key = |k| dbs[0].span_key(&t(), &[int(k)]).unwrap();
    let (low, high) = (key(1000), key(5000));
    dbs[0].set_span_bounds(Bounds::serving(1, Interval { low: Vec::new(), high: Some(low.clone()) }, (0, 2))).unwrap();
    dbs[1].set_span_bounds(Bounds::serving(2, Interval { low, high: Some(high.clone()) }, (1, 3))).unwrap();
    dbs[2].set_span_bounds(Bounds::serving(3, Interval { low: high, high: None }, (2, 0))).unwrap();
    (dbs, ranges)
}

/// Every range's rows of T, each read of the keys its range holds, as a
/// range given a ranger reads every range's.
pub(super) fn tables(dbs: &[Database; 3]) -> [Vec<String>; 3] {
    let own = |db: &Database, keys: &str| rows(&db.session("APP"), &format!("SELECT K, V FROM T WHERE {keys} ORDER BY K")).unwrap();
    [own(&dbs[0], "K < 1000"), own(&dbs[1], "K >= 1000 AND K < 5000"), own(&dbs[2], "K >= 5000")]
}

pub(super) fn strings(rows: &[&str]) -> Vec<String> {
    rows.iter().map(|r| (*r).to_owned()).collect()
}

/// Verifies: [EXTENSION] RULES.md D3772, D3775. Rows inserted on range 1
/// go to the ranges their keys go to: a batch of three rows one to each
/// range, and a row alone. Range 1 knows only its own bounds at first, so
/// the row of range 3 goes first toward it, to range 2, which says what it
/// holds, and range 1 sends it on. An update giving a row of range 1 a key
/// of range 3 moves it there. Nothing shows on another range before the
/// commit.
#[test]
fn rows_go_to_the_ranges_their_keys_go_to() {
    let (dbs, _ranges) = three();
    let s = dbs[0].session("APP");
    exec(&s, "INSERT INTO T VALUES (50, 1), (1500, 2), (7000, 3)").unwrap();
    exec(&s, "INSERT INTO T VALUES (1600, 4)").unwrap();
    assert_eq!(table(&dbs[1]), Vec::<String>::new(), "nothing shows before the commit");
    s.commit().unwrap();
    assert_eq!(tables(&dbs), [strings(&["50,1"]), strings(&["1500,2", "1600,4"]), strings(&["7000,3"])]);
    exec(&s, "UPDATE T SET K = 7100 WHERE K = 50").unwrap();
    s.commit().unwrap();
    assert_eq!(tables(&dbs), [strings(&[]), strings(&["1500,2", "1600,4"]), strings(&["7000,3", "7100,1"])]);
}

/// Verifies: [EXTENSION] RULES.md D3775. A statement refused on one range
/// is undone on every range: a key taken on range 2 fails the statement,
/// SQLCODE -201, and its rows of ranges 1 and 2 are gone. A batch of
/// 1101 rows, 1100 of range 2, sent there in writes of 512 changes as
/// CLUSTER.BATCH_CHANGES says, as the statement runs, and one of range 3,
/// whose writer is down, fails with
/// SQLCODE -919 and leaves nothing on any range. The transaction goes on
/// and commits what came before.
#[test]
fn a_statement_failing_on_a_range_is_undone_on_every_range() {
    let (dbs, ranges) = three();
    let s = dbs[0].session("APP");
    exec(&s, "INSERT INTO T VALUES (1500, 2)").unwrap();
    let taken = exec(&s, "INSERT INTO T VALUES (40, 0), (1501, 5), (1500, 6), (7001, 7)").err();
    assert_eq!(taken, Some(Code::Constraint));
    ranges.release(3);
    exec(&s, "SET CLUSTER.BATCH_CHANGES = 512").unwrap();
    let values: Vec<String> = (1000..2100).map(|k| format!("({k}, 0)")).chain(["(41, 0)".to_owned(), "(9000, 0)".to_owned()]).collect();
    let down = exec(&s, &format!("INSERT INTO T VALUES {}", values.join(", "))).err();
    assert_eq!(down, Some(Code::Connection));
    s.commit().unwrap();
    ranges.hold(3, &dbs[2]);
    assert_eq!(tables(&dbs), [strings(&[]), strings(&["1500,2"]), strings(&[])]);
}

/// Verifies: [EXTENSION] RULES.md D3773, D3775. A transaction whose rows
/// went to three ranges, its links then lost before its commit, is
/// rolled back on every range, its commit refused with SQLCODE -919.
#[test]
fn a_transaction_whose_links_are_lost_keeps_nothing() {
    let (dbs, ranges) = three();
    let s = dbs[0].session("APP");
    exec(&s, "INSERT INTO T VALUES (60, 1), (1700, 2), (8000, 3)").unwrap();
    for ended in ranges.lose_links() {
        ended.unwrap();
    }
    assert_eq!(s.commit().err().map(|e| e.code), Some(Code::Connection));
    assert_eq!(tables(&dbs), [strings(&[]), strings(&[]), strings(&[])]);
}

/// Verifies: [EXTENSION] RULES.md D3775. A branch names the rows it is
/// sent to insert by the ids the coordinator gives them, so a later write
/// updates or deletes one by its id, and a fetch reads it, a row of no
/// values for an id it holds no row of. A row whose key the range does
/// not hold is refused with away, naming the ranges either side of it
/// and the keys it holds, and nothing of that write is changed.
#[test]
fn a_branch_names_the_rows_it_is_sent_by_the_ids_given() {
    let (dbs, _ranges) = three();
    let s = dbs[0].session("APP");
    let write = |changes| s.ask_branch(2, &Message::Write(t(), changes)).unwrap().last;
    let first = INSERTED;
    assert!(matches!(write(vec![Change::InsertId(first, vec![int(1200), int(1)])]), Message::Done(1)));
    assert!(matches!(write(vec![Change::UpdateId(first, vec![int(1200), int(2)])]), Message::Done(1)));
    let fetched = s.ask_branch(2, &Message::Fetch(t(), vec![first, first | 7])).unwrap().rows;
    assert_eq!(format!("{fetched:?}"), format!("{:?}", [vec![int(1200), int(2)], vec![]]));
    let away = write(vec![Change::InsertId(first | 1, vec![int(1300), int(0)]), Change::InsertId(first | 2, vec![int(10), int(0)])]);
    let Message::Away(below, above, keys) = away else { panic!("not away: {away:?}") };
    assert_eq!((below, above, Some(keys)), (1, 3, dbs[1].span_bounds().map(|b| b.keys)));
    assert!(matches!(write(vec![Change::DeleteId(first)]), Message::Done(1)));
    s.commit().unwrap();
    assert_eq!(table(&dbs[1]), Vec::<String>::new());
}

/// Verifies: [EXTENSION] RULES.md D3774, D3775. Range 1 reads the rows
/// of every range: a whole scan in the order of the key, a count, a point
/// read of a key of range 3, its own rows written in the transaction among
/// them. An update and a delete of rows read on other ranges change them
/// there, through the ids their scans gave them, and a point read of a key
/// of its own range sends nothing.
#[test]
fn a_statement_reads_and_changes_the_rows_of_every_range() {
    let (dbs, _ranges) = three();
    let s = dbs[0].session("APP");
    exec(&s, "INSERT INTO T VALUES (50, 1), (1500, 2), (7000, 3), (1600, 4)").unwrap();
    assert_eq!(rows(&s, "SELECT K, V FROM T ORDER BY K").unwrap(), strings(&["50,1", "1500,2", "1600,4", "7000,3"]));
    assert_eq!(rows(&s, "SELECT COUNT(*) FROM T").unwrap(), strings(&["4"]));
    assert_eq!(rows(&s, "SELECT V FROM T WHERE K = 7000").unwrap(), strings(&["3"]));
    assert_eq!(rows(&s, "SELECT V FROM T WHERE K = 50").unwrap(), strings(&["1"]));
    exec(&s, "UPDATE T SET V = V + 10 WHERE K > 1000").unwrap();
    exec(&s, "DELETE FROM T WHERE K = 1600").unwrap();
    s.commit().unwrap();
    assert_eq!(tables(&dbs), [strings(&["50,1"]), strings(&["1500,12"]), strings(&["7000,13"])]);
    assert_eq!(rows(&s, "SELECT K, V FROM T ORDER BY K DESC").unwrap(), strings(&["7000,13", "1500,12", "50,1"]));
    s.commit().unwrap();
}

/// Verifies: [EXTENSION] RULES.md D3773. A transaction of a spanning
/// database that opened no branch commits as any transaction does. It
/// sends nothing, its row is committed on its own range, and its log
/// holds no prepare record, as it has no branch to agree with.
#[test]
fn a_transaction_of_its_own_range_alone_commits_with_no_prepare() {
    let log = Arc::new(MemoryLog::new());
    let (dbs, ranges) = three_with(Arc::clone(&log));
    let s = dbs[0].session("APP");
    let before = ranges.messages();
    exec(&s, "INSERT INTO T VALUES (50, 1)").unwrap();
    assert_eq!(rows(&s, "SELECT V FROM T WHERE K = 50").unwrap(), strings(&["1"]));
    s.commit().unwrap();
    assert_eq!(ranges.messages(), before);
    assert_eq!(rows(&dbs[0].session("APP"), "SELECT K, V FROM T").unwrap(), strings(&["50,1"]));
    let types = TypeRegistry::default();
    let prepared = log
        .read_from(Lsn(0))
        .map(|read| Record::decode(&read.unwrap().1, &types).unwrap())
        .filter(|record| matches!(record.change, Logged::Prepared { .. }))
        .count();
    assert_eq!(prepared, 0);
}

/// Verifies: diagnostic only.
#[test]
fn diag_alone() {
    let (dbs, ranges) = three();
    let s = dbs[0].session("APP");
    for sql in ["INSERT INTO T VALUES (50, 1)", "SELECT V FROM T WHERE K = 50"] {
        let before = ranges.messages();
        let got = s.run(sql).map(|_| ());
        eprintln!("DIAG {sql}: {got:?} messages {}", ranges.messages() - before);
    }
    let before = ranges.messages();
    eprintln!("DIAG commit {:?} messages {}", s.commit(), ranges.messages() - before);
    let s = dbs[0].session("APP");
    exec(&s, "INSERT INTO T VALUES (1500, 2)").unwrap();
    let taken = s.run("INSERT INTO T VALUES (40, 0), (1501, 5), (1500, 6), (7001, 7)").map(|_| ());
    eprintln!("DIAG taken {taken:?}");
    ranges.release(3);
    exec(&s, "SET CLUSTER.BATCH_CHANGES = 512").unwrap();
    let values: Vec<String> = (1000..2100).map(|k| format!("({k}, 0)")).chain(["(41, 0)".to_owned(), "(9000, 0)".to_owned()]).collect();
    eprintln!("DIAG down {:?}", s.run(&format!("INSERT INTO T VALUES {}", values.join(", "))).map(|_| ()));
}
