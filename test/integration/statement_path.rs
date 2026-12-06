//! What each statement does about its transaction, made lighter (RULES.md
//! D3710 to D3714, D3860, D3861). A prepared query run in a transaction of its own,
//! as a server runs a statement that ends its transaction, still keeps
//! what each isolation level promises [ISO/IEC 9075:1992 §4.28, §14.1
//! GR5]. Each such statement reads every commit before it and no change
//! not committed. A READ COMMITTED statement reads at a snapshot of its
//! own, the one it has kept while no commit ended since. SERIALIZABLE
//! still refuses a writer whose reads a commit changed, with read-only
//! statements between, so the read-only anomaly cannot be seen. Each
//! transaction is new, though a session makes it in the object of its
//! last, and ends whole, its constraint modes with it. Each statement is
//! bound with the time zone set as it begins, parsed once as it was set.

use turborel::db::{Database, Prepared, Session};
use turborel::error::Code;
use turborel::value::{Decimal, Value};

use crate::common::rows;

/// Every isolation level.
const LEVELS: [&str; 4] = ["READ UNCOMMITTED", "READ COMMITTED", "REPEATABLE READ", "SERIALIZABLE"];

/// A database of `T (K, V)` holding (1, 10) and (2, 20), committed.
fn database() -> Database {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, V INTEGER)").unwrap();
    let s = db.session("A");
    s.run("INSERT INTO T VALUES (1, 10), (2, 20)").unwrap();
    s.commit().unwrap();
    db
}

/// `k` as an INTEGER's value.
fn int(k: i32) -> Value {
    Value::Exact(Decimal::new(i128::from(k), 0))
}

/// `query` run with the key `k` in a transaction of its own at `level`,
/// opened, read to its end and committed, as a server runs a request that
/// ends its transaction. It gives the rows read.
fn alone(s: &Session, (query, level): (&Prepared, &str), k: i32) -> Vec<String> {
    s.run(&format!("SET TRANSACTION ISOLATION LEVEL {level}")).unwrap();
    let mut cursor = s.open_prepared(query, &[int(k)]).unwrap();
    let mut read = Vec::new();
    while let Some(row) = cursor.fetch().unwrap() {
        read.extend(row.iter().map(ToString::to_string));
    }
    drop(cursor);
    s.commit().unwrap();
    assert!(s.transaction().is_none(), "{level}: its transaction ended");
    read
}

/// Verifies: [ISO/IEC 9075:1992 §4.28, §14.1 GR5]; [DESIGN] RULES.md
/// D3711, D3713. At every level, a prepared query run again and again in
/// a transaction of its own reads what committed before it. It reads the
/// same value while nothing commits, the value another session committed
/// once it has, and never a change not yet committed.
#[test]
fn each_statement_alone_reads_every_commit_before_it_at_every_level() {
    for level in LEVELS {
        let db = database();
        let (s, other) = (db.session("A"), db.session("A"));
        let query = s.prepare("SELECT V FROM T WHERE K = ?").unwrap();
        for _ in 0..3 {
            assert_eq!(alone(&s, (&query, level), 1), ["10"], "{level}: nothing committed");
        }
        other.run("UPDATE T SET V = 11 WHERE K = 1").unwrap();
        assert_eq!(alone(&s, (&query, level), 1), ["10"], "{level}: no dirty read");
        other.commit().unwrap();
        assert_eq!(alone(&s, (&query, level), 1), ["11"], "{level}: the commit before it");
        assert_eq!(alone(&s, (&query, level), 2), ["20"], "{level}: the other row");
        other.run("UPDATE T SET V = 12 WHERE K = 1").unwrap();
        other.commit().unwrap();
        assert_eq!(alone(&s, (&query, level), 1), ["12"], "{level}: the next commit");
    }
}

/// Verifies: [ISO/IEC 9075:1992 §14.1 GR5]; [DESIGN] RULES.md D3711. A
/// READ COMMITTED transaction's statements each read what committed
/// before it. A statement after one that saw no commit end reads as it
/// did, and one after a commit ended reads that commit, whether the
/// statement is prepared or not.
#[test]
fn read_committed_statements_read_each_commit_before_them_14_1() {
    let db = database();
    let (s, other) = (db.session("A"), db.session("A"));
    let query = s.prepare("SELECT V FROM T WHERE K = ?").unwrap();
    let prepared = |k: i32| {
        let mut cursor = s.open_prepared(&query, &[int(k)]).unwrap();
        let row = cursor.fetch().unwrap().unwrap();
        row.iter().map(ToString::to_string).collect::<Vec<_>>()
    };
    s.run("SET TRANSACTION ISOLATION LEVEL READ COMMITTED").unwrap();
    assert_eq!(prepared(1), ["10"]);
    assert_eq!(prepared(1), ["10"], "no commit ended between");
    assert_eq!(rows(&s, "SELECT V FROM T WHERE K = 2"), Ok(vec!["20".to_owned()]));
    other.run("UPDATE T SET V = 11 WHERE K = 1").unwrap();
    other.run("UPDATE T SET V = 21 WHERE K = 2").unwrap();
    assert_eq!(prepared(1), ["10"], "no dirty read");
    other.commit().unwrap();
    assert_eq!(prepared(1), ["11"], "a commit ended between");
    assert_eq!(rows(&s, "SELECT V FROM T WHERE K = 2"), Ok(vec!["21".to_owned()]));
    assert_eq!(prepared(2), ["21"]);
    s.commit().unwrap();
}

/// Verifies: [ISO/IEC 9075:1992 §4.28]; [DESIGN] RULES.md D29, D3712. A
/// SERIALIZABLE writer reads both rows. Another changes one of them and
/// commits, and a read-only statement in a transaction of its own then
/// reads that change. The writer then changes the other row, and its
/// commit is refused as a serialization failure (SQLCODE -911), since its
/// read was changed by a commit after its snapshot. Had it committed, the
/// read-only statement would have seen the second change's cause without
/// it, the read-only anomaly. The rows are as the two commits left them.
#[test]
fn a_read_only_statement_between_leaves_serializable_refusing_the_writer_4_28() {
    let db = database();
    let (writer, other, reader) = (db.session("A"), db.session("A"), db.session("A"));
    let query = reader.prepare("SELECT SUM(V) FROM T WHERE K <= ?").unwrap();
    writer.run("SET TRANSACTION ISOLATION LEVEL SERIALIZABLE").unwrap();
    assert_eq!(rows(&writer, "SELECT SUM(V) FROM T"), Ok(vec!["30".to_owned()]));
    other.run("SET TRANSACTION ISOLATION LEVEL SERIALIZABLE").unwrap();
    other.run("UPDATE T SET V = V + 5 WHERE K = 1").unwrap();
    other.commit().unwrap();
    assert_eq!(alone(&reader, (&query, "SERIALIZABLE"), 2), ["35"], "the reader sees the commit before it");
    writer.run("UPDATE T SET V = V + 100 WHERE K = 2").unwrap();
    assert_eq!(writer.commit().map_err(|e| e.code), Err(Code::Conflict), "the writer's read was changed");
    assert_eq!(alone(&reader, (&query, "SERIALIZABLE"), 2), ["35"], "nothing of the writer committed");
}

/// Verifies: [ISO/IEC 9075:1992 §4.9]; [DESIGN] RULES.md D3710. A session
/// whose statements found no temporary table, so it looks no more while
/// the definitions stay, finds one another session then creates. Its
/// rows are the session's own instance's, and the other session's
/// instance is empty.
#[test]
fn a_temporary_table_created_after_statements_found_none_is_the_sessions_own_4_9() {
    let db = database();
    let (s, other) = (db.session("A"), db.session("A"));
    let query = s.prepare("SELECT V FROM T WHERE K = ?").unwrap();
    for _ in 0..2 {
        assert_eq!(alone(&s, (&query, "SERIALIZABLE"), 1), ["10"]);
    }
    other.run("CREATE GLOBAL TEMPORARY TABLE G (X INTEGER) ON COMMIT PRESERVE ROWS").unwrap();
    other.commit().unwrap();
    s.run("INSERT INTO G VALUES (7)").unwrap();
    s.commit().unwrap();
    assert_eq!(rows(&s, "SELECT X FROM G"), Ok(vec!["7".to_owned()]), "its own instance");
    assert_eq!(rows(&other, "SELECT COUNT(*) FROM G"), Ok(vec!["0".to_owned()]), "the other's instance");
    s.commit().unwrap();
    assert_eq!(alone(&s, (&query, "SERIALIZABLE"), 1), ["10"]);
    assert_eq!(rows(&s, "SELECT X FROM G"), Ok(vec!["7".to_owned()]), "kept as its statements go on");
}

/// Verifies: [X3.135-1986 §7.3 GR2a, §8.2 GR1]; [DESIGN] RULES.md
/// D3714. Each prepared query run alone is a transaction of its own, a
/// new one each time though its session makes each in the object of the
/// last. Each has an id no other had, and once each is committed no
/// transaction is open in the database.
#[test]
fn each_statement_alone_is_a_new_transaction_ended_whole_8_2() {
    let db = database();
    let s = db.session("A");
    let query = s.prepare("SELECT V FROM T WHERE K = ?").unwrap();
    let mut ids = Vec::new();
    for k in [1, 2, 1, 2, 1] {
        let mut cursor = s.open_prepared(&query, &[int(k)]).unwrap();
        ids.push(s.transaction().expect("a transaction runs the query"));
        assert!(cursor.fetch().unwrap().is_some());
        drop(cursor);
        s.commit().unwrap();
        assert_eq!(s.transaction(), None);
        assert_eq!(db.active_transactions().unwrap(), 0, "no transaction is left open");
    }
    let mut distinct = ids.clone();
    distinct.sort_unstable();
    distinct.dedup();
    assert_eq!(distinct.len(), ids.len(), "each transaction is new: {ids:?}");
}

/// Verifies: [X3.135-1986 §8.2 GR1, §8.9 GR1]; [DESIGN] RULES.md D3714.
/// A transaction made in the object of one that committed a change undoes
/// only its own changes as it rolls back, and the next reads what the
/// first committed. A transaction made after one that rolled back writes
/// and commits as any other.
#[test]
fn a_transaction_after_one_ended_undoes_only_its_own_changes_8_9() {
    let db = database();
    let s = db.session("A");
    s.run("INSERT INTO T VALUES (3, 30)").unwrap();
    s.commit().unwrap();
    s.run("INSERT INTO T VALUES (4, 40)").unwrap();
    s.run("UPDATE T SET V = 31 WHERE K = 3").unwrap();
    s.rollback().unwrap();
    assert_eq!(rows(&s, "SELECT K, V FROM T ORDER BY K"), Ok(vec!["1,10".to_owned(), "2,20".to_owned(), "3,30".to_owned()]));
    s.commit().unwrap();
    s.run("INSERT INTO T VALUES (5, 50)").unwrap();
    s.commit().unwrap();
    assert_eq!(rows(&s, "SELECT COUNT(*) FROM T"), Ok(vec!["4".to_owned()]));
    s.commit().unwrap();
    assert_eq!(db.active_transactions().unwrap(), 0);
}

/// Verifies: [ISO/IEC 9075:1992 §14.2 GR1, §14.3 GR4]; [DESIGN] RULES.md
/// D3714. The constraint modes a transaction set end with its commit, and
/// a transaction that set none leaves none. So after a commit with a
/// constraint deferred, the next transaction checks it at once.
#[test]
fn constraint_modes_end_with_the_commit_of_their_transaction_14_2() {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE P (K INTEGER PRIMARY KEY, V INTEGER CONSTRAINT POS CHECK (V > 0) DEFERRABLE INITIALLY IMMEDIATE)").unwrap();
    let s = db.session("A");
    s.run("INSERT INTO P VALUES (1, 1)").unwrap();
    s.commit().unwrap();
    s.run("SET CONSTRAINTS POS DEFERRED").unwrap();
    s.run("INSERT INTO P VALUES (2, -2)").unwrap();
    s.run("UPDATE P SET V = 2 WHERE K = 2").unwrap();
    s.commit().unwrap();
    assert_eq!(s.run("INSERT INTO P VALUES (3, -3)").map(drop).map_err(|e| e.code), Err(Code::Constraint), "checked at once again");
    s.rollback().unwrap();
    assert_eq!(rows(&s, "SELECT K FROM P ORDER BY K"), Ok(vec!["1".to_owned(), "2".to_owned()]));
}

/// Verifies: [DESIGN] RULES.md D3861 [ISO/IEC 9075:1992 §6.8 GR3,
/// §4.5.1]. Each statement is bound with the displacement SESSION.TIME_ZONE
/// gives as it begins, the session's own while it sets one and the
/// database's otherwise, though the session keeps the database's it read
/// while its snapshot is the same. A value refused leaves the one set
/// before [ISO/IEC 9075-2:2023 §4.41.5].
#[test]
fn each_statement_is_bound_with_the_time_zone_set_as_it_begins_6_8() {
    let db = database();
    let s = db.session("A");
    let hour = |s: &Session| {
        let read = rows(s, "SELECT EXTRACT(TIMEZONE_HOUR FROM CURRENT_TIMESTAMP) FROM T WHERE K = 1").unwrap();
        s.commit().unwrap();
        read
    };
    db.set_setting("SESSION.TIME_ZONE", &Value::Char("+02:00".into())).unwrap();
    assert_eq!((hour(&s), hour(&s)), (vec!["2".to_owned()], vec!["2".to_owned()]), "the database's, read and kept");
    db.set_setting("SESSION.TIME_ZONE", &Value::Char("-03:00".into())).unwrap();
    assert_eq!(hour(&s), ["-3"], "the database's changed in a new snapshot");
    s.run("SET SESSION.TIME_ZONE = '+05:00'").unwrap();
    assert_eq!(hour(&s), ["5"], "its own");
    assert!(s.run("SET SESSION.TIME_ZONE = '+25:00'").is_err());
    assert_eq!(hour(&s), ["5"], "a value refused leaves the one set before");
    s.run("SET TIME ZONE LOCAL").unwrap();
    assert_eq!(hour(&s), ["-3"], "the database's again");
}
