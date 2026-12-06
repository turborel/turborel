//! \[EXTENSION\] Reads that reach the other ranges of a spanning table, and
//! reads that do not (RULES.md D3774). The three ranges of `routed.rs`
//! hold T, and L besides, keyed by A, its keys wholly on the range its tag
//! puts them on, as the bounds are T's keys. Each row of L names a row of
//! T by B, half on range 2 and half on range 3.

use std::sync::Arc;

use turborel::catalog::QualifiedName;
use turborel::db::{Database, Direct, Session};
use turborel::error::Code;
use turborel_test_support::spans::LocalRanges;

use super::routed::{strings, three};
use crate::common::{exec, rows};

/// The rows of L, and of T those of L name.
const ROWS: i64 = 300;

/// The lines of the plan EXPLAIN `sql` shows in `s`, run directly.
fn explained(s: &Session, sql: &str) -> String {
    let Ok(Direct::Rows(mut cursor)) = s.direct(sql) else { panic!("{sql} shows no plan") };
    let mut lines = Vec::new();
    while let Some(row) = cursor.fetch().unwrap() {
        lines.push(row.iter().map(ToString::to_string).collect::<String>());
    }
    lines.join("\n")
}

/// The three ranges, L made on each with range 1's tag, T holding 50 and
/// 60 on range 1 and the row each row of L names, committed.
fn filled() -> ([Database; 3], Arc<LocalRanges>) {
    let (dbs, ranges) = three();
    let l = QualifiedName { auth: "APP".into(), ident: "L".into() };
    let schema = "CREATE TABLE L (A INTEGER NOT NULL PRIMARY KEY, B INTEGER)";
    let first = dbs[0].session("APP");
    first.run(schema).unwrap();
    first.commit().unwrap();
    let tag = dbs[0].span_tag(&l).unwrap().unwrap();
    for db in &dbs[1..] {
        let s = db.session("APP");
        s.set_span_tags(vec![(l.clone(), tag)]).unwrap();
        s.run(schema).unwrap();
        s.commit().unwrap();
    }
    let s = dbs[0].session("APP");
    let named = |a: i64| if a % 2 == 1 { 1000 + a } else { 6000 + a };
    let ls: Vec<String> = (1..=ROWS).map(|a| format!("({a}, {})", named(a))).collect();
    let ts: Vec<String> = (1..=ROWS).map(|a| format!("({}, {a})", named(a))).collect();
    exec(&s, &format!("INSERT INTO L VALUES {}", ls.join(", "))).unwrap();
    exec(&s, &format!("INSERT INTO T VALUES (50, 1), (60, 2), {}", ts.join(", "))).unwrap();
    s.commit().unwrap();
    (dbs, ranges)
}

/// Verifies: [EXTENSION] RULES.md D3774. A read of keys range 1 holds,
/// a point read and a range of its primary key, sends no message though
/// T spans three ranges. A point read of a key of range 3 finds its row
/// there, and a whole read of L reads it wherever it lies.
#[test]
fn a_read_of_keys_its_own_range_holds_sends_nothing() {
    let (dbs, ranges) = filled();
    let s = dbs[0].session("APP");
    let before = ranges.messages();
    assert_eq!(rows(&s, "SELECT V FROM T WHERE K = 50").unwrap(), strings(&["1"]));
    assert_eq!(rows(&s, "SELECT K, V FROM T WHERE K BETWEEN 10 AND 900 ORDER BY K").unwrap(), strings(&["50,1", "60,2"]));
    assert_eq!(rows(&s, "SELECT V FROM T WHERE K = 70").unwrap(), Vec::<String>::new());
    assert_eq!(ranges.messages(), before, "keys of its own range");
    assert_eq!(rows(&s, "SELECT V FROM T WHERE K = 6002").unwrap(), strings(&["2"]));
    assert!(ranges.messages() > before, "a key of range 3");
    assert_eq!(rows(&s, "SELECT COUNT(*) FROM L").unwrap(), strings(&["300"]));
    s.commit().unwrap();
}

/// Verifies: [EXTENSION] RULES.md D3774, D3775. A join of L's 300 rows
/// with the rows of T they name, on ranges 2 and 3, finds each, with a
/// filter and set functions over them, in far fewer messages than rows:
/// each range is asked its keys together. Asked in batches of 16 keys
/// (CLUSTER.BATCH_CHANGES), it finds the same rows.
#[test]
fn a_join_asks_each_range_its_keys_together() {
    let (dbs, ranges) = filled();
    let s = dbs[0].session("APP");
    let join = "SELECT COUNT(*), SUM(T.V) FROM L, T WHERE T.K = L.B";
    let before = ranges.messages();
    assert_eq!(rows(&s, join).unwrap(), strings(&["300,45150"]));
    let sent = ranges.messages().saturating_sub(before);
    assert!(sent < 40, "{sent} messages for 300 rows");
    let filtered = "SELECT COUNT(*) FROM L, T WHERE T.K = L.B AND T.V > 100 AND L.A <= 250";
    assert_eq!(rows(&s, filtered).unwrap(), strings(&["150"]));
    exec(&s, "SET CLUSTER.BATCH_CHANGES = 16").unwrap();
    assert_eq!(rows(&s, join).unwrap(), strings(&["300,45150"]));
    s.commit().unwrap();
}

/// Verifies: [EXTENSION] RULES.md D3774. A read reaching range 3 once its
/// writer is down fails with SQLCODE -919, and the transaction goes on,
/// reading the keys its own range holds.
#[test]
fn a_read_of_a_range_down_fails_and_the_transaction_goes_on() {
    let (dbs, ranges) = filled();
    ranges.release(3);
    let s = dbs[0].session("APP");
    assert_eq!(rows(&s, "SELECT COUNT(*) FROM L, T WHERE T.K = L.B"), Err(Code::Connection));
    assert_eq!(rows(&s, "SELECT V FROM T WHERE K = 60").unwrap(), strings(&["2"]));
}

/// Verifies: [EXTENSION] RULES.md D3774. EXPLAIN names each read that may
/// reach other ranges and how it reaches them: the join of L and T names
/// T, whose keys lie on ranges 2 and 3. A database with no ranges names
/// none.
#[test]
fn explain_names_the_reads_that_reach_other_ranges() {
    let (dbs, _ranges) = filled();
    let s = dbs[0].session("APP");
    let shown = explained(&s, "EXPLAIN SELECT COUNT(*) FROM L, T WHERE T.K = L.B");
    let line = shown.lines().find(|l| l.starts_with("-- reaches other ranges:")).unwrap_or_default();
    assert!(line.contains("APP.T ("), "{shown}");
    let plain = Database::new();
    plain.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, V INTEGER)").unwrap();
    let shown = explained(&plain.session("APP"), "EXPLAIN SELECT V FROM T");
    assert!(!shown.contains("reaches other ranges"), "{shown}");
}

/// Verifies: [EXTENSION] RULES.md D3774, D3788. A branch's answer of more
/// rows than one octet counts comes back whole across the link: 400 rows
/// on range 2, read by a scan and by an index join of their keys, are each
/// counted and summed whole.
#[test]
fn an_answer_of_many_rows_comes_back_whole() {
    let (dbs, _ranges) = filled();
    let s = dbs[0].session("APP");
    let ts: Vec<String> = (2000..2400).map(|k| format!("({k}, 1)")).collect();
    exec(&s, &format!("INSERT INTO T VALUES {}", ts.join(", "))).unwrap();
    let ls: Vec<String> = (2000..2400).map(|k| format!("({k}, {k})")).collect();
    exec(&s, &format!("INSERT INTO L VALUES {}", ls.join(", "))).unwrap();
    s.commit().unwrap();
    assert_eq!(rows(&s, "SELECT COUNT(*), SUM(V) FROM T WHERE K BETWEEN 2000 AND 2399").unwrap(), strings(&["400,400"]));
    assert_eq!(rows(&s, "SELECT COUNT(*), SUM(T.V) FROM L, T WHERE T.K = L.B AND L.A >= 2000").unwrap(), strings(&["400,400"]));
    s.commit().unwrap();
}

/// Verifies: diagnostic only.
#[test]
fn diag_reads() {
    let (dbs, ranges) = filled();
    let s = dbs[0].session("APP");
    for sql in [
        "SELECT V FROM T WHERE K = 50",
        "SELECT K, V FROM T WHERE K BETWEEN 10 AND 900 ORDER BY K",
        "SELECT V FROM T WHERE K = 70",
        "SELECT COUNT(*), SUM(T.V) FROM L, T WHERE T.K = L.B",
    ] {
        let before = ranges.messages();
        let got = s.run(sql).map(|_| ());
        eprintln!("DIAG {sql}: {got:?} messages {}", ranges.messages() - before);
        eprintln!("DIAG plan: {}", explained(&s, &format!("EXPLAIN {sql}")));
    }
    s.commit().unwrap();
}
