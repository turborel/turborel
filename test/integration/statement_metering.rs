//! What STATEMENT_STATISTICS counts of each statement beside its time and
//! rows (RULES.md D2540 to D2545), STATEMENT_LATENCY's buckets, and when the
//! counts of the statistics views began (RULES.md D2550).

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use turborel::clock::{Clock, FixedClock};
use turborel::db::{Database, OpenOptions, Session, Standby};
use turborel::disk::io::FileSystem;
use turborel::disk::memory::MemoryFileSystem;
use turborel::log::MemoryLog;
use turborel::value::Value;

use crate::common::{Scratch, locked, number, os, rows};
use crate::following::{Given, give, last, primary};

/// One value of `sql`, read by `s`.
fn one(s: &Session, sql: &str) -> String {
    rows(s, sql).unwrap().remove(0)
}

/// What `s` reads of the columns `columns` of STATEMENT_STATISTICS's row
/// whose text begins as `text`.
fn spent(s: &Session, columns: &str, text: &str) -> String {
    one(s, &format!("SELECT {columns} FROM INFORMATION_SCHEMA.STATEMENT_STATISTICS WHERE STATEMENT_TEXT LIKE '{text}%'"))
}

/// A database kept in files under `scratch`, with APP's table T of 200
/// rows keyed by K, and an index on V.
fn filed(scratch: &Scratch) -> Database {
    let db = Database::new();
    db.open_files(&os(), &scratch.path("db"), &OpenOptions::default()).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, V INTEGER)").unwrap();
    let s = db.session("APP");
    for k in 0..200 {
        s.run(&format!("INSERT INTO T VALUES ({k}, {})", k % 7)).unwrap();
    }
    s.commit().unwrap();
    s.run("CREATE INDEX TV ON T (V)").unwrap();
    s.commit().unwrap();
    db
}

/// Verifies: [EXTENSION] RULES.md D2540, D2541. A statement of a database
/// kept in files counts the pages its reads found in the pool, and the
/// bytes its commits wrote to the log. A statement that read nothing from
/// a file and wrote nothing counts no bytes. The columns are never null.
#[test]
fn a_statement_counts_its_pages_and_bytes() {
    let scratch = Scratch::new("statement-metering-bytes");
    let db = filed(&scratch);
    let s = db.session("APP");
    rows(&s, "SELECT COUNT(*) FROM T WHERE K >= 0").unwrap();
    s.run("UPDATE T SET V = V + 1 WHERE K = 3").unwrap();
    s.run("COMMIT").unwrap();
    assert_eq!(spent(&s, "POOL_HITS + POOL_MISSES > 0", "SELECT COUNT"), "TRUE", "the scan asked the pool");
    assert_eq!(spent(&s, "BYTES_WRITTEN > 0", "COMMIT"), "TRUE", "the commit wrote the log");
    assert_eq!(spent(&s, "BYTES_READ, BYTES_WRITTEN", "SELECT COUNT"), "0,0", "the pages were held");
}

/// Verifies: [EXTENSION] RULES.md D2543. A wait for a worker the server
/// tells is the next statement's, taken once. A wait told twice before a
/// statement is the last told. No statement waited for a lock or for I/O
/// that it did not wait for.
#[test]
fn a_wait_for_a_worker_is_the_next_statements() {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER)").unwrap();
    let s = db.session("APP");
    s.waited_for_worker(Duration::from_micros(3));
    s.waited_for_worker(Duration::from_micros(7));
    rows(&s, "SELECT K FROM T").unwrap();
    rows(&s, "SELECT K FROM T").unwrap();
    let read = "WORKER_WAIT_MICROS, LOCK_WAIT_MICROS, IO_WAIT_MICROS, CALLS";
    assert_eq!(spent(&s, read, "SELECT K"), "7,0,0,2", "the first call's alone, the last told");
}

/// Verifies: [EXTENSION] RULES.md D2543. A statement that waited for a
/// table's lock, until LOCKS.TIMEOUT_MS refused it, counts the wait as one
/// for a lock and none for I/O, its call tallied though it failed.
#[test]
fn a_wait_for_a_lock_is_counted_as_one() {
    let (db, holder) = locked();
    let waiter = db.session("X");
    waiter.run("SET LOCKS.TIMEOUT_MS = 30").unwrap();
    assert!(waiter.run("INSERT INTO L VALUES (2)").is_err(), "refused past its timeout");
    holder.commit().unwrap();
    let columns = "LOCK_WAIT_MICROS >= 30000, IO_WAIT_MICROS, CALLS";
    assert_eq!(spent(&waiter, columns, "INSERT INTO L"), "TRUE,0,2", "the holder's insert and the waiter's");
}

/// Verifies: [EXTENSION] RULES.md D2544. STATEMENT_LATENCY shows each
/// statement's calls by the bucket of their latency, the buckets' calls
/// summing to its CALLS. Each bucket's bounds double, its lower the
/// upper of the one before, the first's 0 and the last's none.
#[test]
fn latency_buckets_sum_to_the_calls() {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER)").unwrap();
    let s = db.session("APP");
    for k in 0..5 {
        s.run(&format!("INSERT INTO T VALUES ({k})")).unwrap();
    }
    let summed = "SELECT SUM(L.CALLS), MIN(S.CALLS) FROM INFORMATION_SCHEMA.STATEMENT_LATENCY L \
                  JOIN INFORMATION_SCHEMA.STATEMENT_STATISTICS S ON L.STATEMENT_ID = S.STATEMENT_ID AND L.USER_NAME = S.USER_NAME \
                  WHERE S.STATEMENT_TEXT LIKE 'INSERT%'";
    assert_eq!(one(&s, summed), "5,5");
    let bounds = "SELECT COUNT(*) FROM INFORMATION_SCHEMA.STATEMENT_LATENCY \
                  WHERE NOT ((BUCKET = 0 AND LOWER_MICROS = 0 AND UPPER_MICROS = 1) \
                  OR (BUCKET BETWEEN 1 AND 25 AND UPPER_MICROS = 2 * LOWER_MICROS) \
                  OR (BUCKET = 26 AND LOWER_MICROS = 33554432 AND UPPER_MICROS IS NULL))";
    assert_eq!(one(&s, bounds), "0", "every bucket's bounds");
}

/// Verifies: [EXTENSION] RULES.md D2545. A query's plan identifier is the
/// same from one run to the next, its literals changed, and as a prepared
/// statement runs it. Another plan, a scan in place of an index's search,
/// has another. A statement that read rows by no plan has none.
#[test]
fn the_same_plan_has_the_same_identifier() {
    let scratch = Scratch::new("statement-metering-plans");
    let db = filed(&scratch);
    let s = db.session("APP");
    rows(&s, "SELECT K FROM T WHERE V = 3").unwrap();
    rows(&s, "SELECT K FROM T WHERE V = 4").unwrap();
    let by_index = spent(&s, "PLAN_ID", "SELECT K FROM T WHERE V");
    assert_eq!(by_index.len(), 16, "{by_index}");
    let prepared = s.prepare("SELECT K FROM T WHERE V = 3").unwrap();
    s.open_prepared(&prepared, &[]).unwrap().fetch().unwrap();
    assert_eq!(spent(&s, "PLAN_ID, CALLS", "SELECT K FROM T WHERE V"), format!("{by_index},3"));
    rows(&s, "SELECT K FROM T WHERE V + 0 = 3").unwrap();
    assert_ne!(spent(&s, "PLAN_ID", "SELECT K FROM T WHERE V +"), by_index, "a scan");
    s.run("SET SCHEMA 'APP'").unwrap();
    assert_eq!(spent(&s, "PLAN_ID IS NULL", "SET SCHEMA"), "TRUE");
}

/// Verifies: [EXTENSION] RULES.md D2542. A session reads the thread's CPU
/// time for its first statement and one in each `CPU_SAMPLED` after, on a
/// system that tells it, and CPU_MICROS is the null value of a statement
/// none of whose calls read it.
#[test]
fn the_cpu_clock_is_read_of_one_statement_in_many() {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER)").unwrap();
    let s = db.session("APP");
    rows(&s, "SELECT K FROM T").unwrap();
    rows(&s, "SELECT K + 1 FROM T").unwrap();
    let first = if cfg!(target_os = "linux") { "1,TRUE" } else { "0,FALSE" };
    assert_eq!(spent(&s, "CPU_CALLS, CPU_MICROS IS NOT NULL", "SELECT K FROM"), first, "the first read");
    assert_eq!(spent(&s, "CPU_CALLS, CPU_MICROS IS NULL", "SELECT K +"), "0,TRUE", "the second not");
}

/// The times, as text, of when the counts of STATEMENT_STATISTICS's
/// queries of T, of TABLE_STATISTICS's T and of INDEX_STATISTICS's
/// `index` began, read by `s`.
fn since(s: &Session, index: &str) -> [String; 3] {
    let statements = spent(s, "COUNTING_SINCE", "SELECT K FROM T");
    let tables = one(s, "SELECT COUNTING_SINCE FROM INFORMATION_SCHEMA.TABLE_STATISTICS WHERE TABLE_NAME = 'T'");
    let indexes = one(s, &format!("SELECT COUNTING_SINCE FROM INFORMATION_SCHEMA.INDEX_STATISTICS WHERE INDEX_NAME = '{index}'"));
    [statements, tables, indexes]
}

/// The time `seconds` from 1970 as a view shows it, under ten.
fn shown_at(seconds: u8) -> String {
    format!("1970-01-01 00:00:0{seconds}.000000+00:00")
}

/// Verifies: [EXTENSION] RULES.md D2550. The counts begin by the clock the
/// database is given. An index made later begins its own then. Setting
/// STATEMENTS.KEPT to 0 and back begins the statements' tallies again,
/// and nothing else's.
#[test]
fn the_views_tell_when_their_counts_began() {
    let db = Database::new();
    let clock = Arc::new(FixedClock::at(1_000_000));
    db.set_clock(Arc::clone(&clock) as Arc<dyn Clock>).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, V INTEGER)").unwrap();
    clock.set(2_000_000);
    let s = db.session("APP");
    s.run("CREATE INDEX TV ON T (V)").unwrap();
    s.commit().unwrap();
    rows(&s, "SELECT K FROM T").unwrap();
    let (began, indexed) = (shown_at(1), shown_at(2));
    assert_eq!(since(&s, "TV"), [began.clone(), began.clone(), indexed.clone()]);
    assert_eq!(db.counted().since, Some(1_000_000), "SERVER's");
    clock.set(3_000_000);
    db.set_setting("STATEMENTS.KEPT", &number(0)).unwrap();
    db.set_setting("STATEMENTS.KEPT", &number(10)).unwrap();
    rows(&s, "SELECT K FROM T").unwrap();
    assert_eq!(since(&s, "TV"), [shown_at(3), began, indexed], "the tallies begun again");
}

/// Verifies: [EXTENSION] RULES.md D2550, D57. A following database opened
/// again in place keeps when its statements' tallies and its tables'
/// counts began, as it keeps the tallies, though its clock has moved on.
#[test]
fn counts_opened_again_in_place_keep_when_they_began() {
    let log = Arc::new(MemoryLog::new());
    let _primary = primary(&log);
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let db = Database::new();
    let clock = Arc::new(FixedClock::at(1_000_000));
    db.set_clock(Arc::clone(&clock) as Arc<dyn Clock>).unwrap();
    db.set_setting("JOBS.POLICY", &Value::Char("MANUAL".into())).unwrap();
    db.set_log_storage(Box::new(Given(Arc::clone(&log)))).unwrap();
    let holds = db.open_following(&fs, Path::new("/db"), &OpenOptions::default()).unwrap();
    give(&db, &log, holds, last(&log));
    rows(&db.session("APP"), "SELECT K FROM T").unwrap();
    clock.set(5_000_000);
    db.depose().unwrap();
    let holds = db.reopen().unwrap();
    give(&db, &log, holds, last(&log));
    let s = db.session("APP");
    rows(&s, "SELECT K FROM T").unwrap();
    let began = shown_at(1);
    assert_eq!(since(&s, "T_V")[..2], [began.clone(), began], "kept in place");
    assert_eq!(spent(&s, "CALLS", "SELECT K FROM T"), "2", "and the tallies");
    assert_eq!(db.counted().since, Some(1_000_000), "SERVER's");
}
