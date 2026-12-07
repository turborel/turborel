//! What STATEMENT_STATISTICS counts of each statement beside its time and
//! rows (RULES.md D2540 to D2545), STATEMENT_LATENCY's buckets, and when the
//! counts of the statistics views began (RULES.md D2550).

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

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
    filed_every(scratch, None)
}

/// As `filed`, its sessions reading the CPU clock once in each `every`,
/// on average, if one is given, from before its first statement.
fn filed_every(scratch: &Scratch, every: Option<Duration>) -> Database {
    let db = Database::new();
    db.open_files(&os(), &scratch.path("db"), &OpenOptions::default()).unwrap();
    if let Some(every) = every {
        db.set_cpu_every(every).unwrap();
    }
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

/// Verifies: [EXTENSION] RULES.md D2545, D2546, D2892. A query's plan
/// identifier is the same from one run to the next, its literals changed,
/// as the calls that read the CPU clock note their plans, the database's
/// sessions reading it at every statement so the mean it learnt has a new
/// session read its first, and as a prepared statement runs it. Another plan, a search of the key's index, has
/// another. A statement that read rows by no plan has none.
#[test]
fn the_same_plan_has_the_same_identifier() {
    let scratch = Scratch::new("statement-metering-plans");
    let db = filed_every(&scratch, Some(Duration::from_nanos(1)));
    let s = db.session("APP");
    rows(&s, "SELECT K FROM T WHERE V = 3").unwrap();
    rows(&s, "SELECT K FROM T WHERE V = 4").unwrap();
    let first = spent(&s, "PLAN_ID", "SELECT K FROM T WHERE V");
    assert_eq!(first.len(), 16, "{first}");
    let prepared = s.prepare("SELECT K FROM T WHERE V = 3").unwrap();
    s.open_prepared(&prepared, &[]).unwrap().fetch().unwrap();
    assert_eq!(spent(&s, "PLAN_ID, CALLS", "SELECT K FROM T WHERE V"), format!("{first},3"));
    let by_key = s.prepare("SELECT K FROM T WHERE K = 3").unwrap();
    s.open_prepared(&by_key, &[]).unwrap().fetch().unwrap();
    assert_ne!(spent(&s, "PLAN_ID", "SELECT K FROM T WHERE K"), first, "by the key");
    s.run("SET SCHEMA 'APP'").unwrap();
    assert_eq!(spent(&s, "PLAN_ID IS NULL", "SET SCHEMA"), "TRUE");
}

/// Verifies: [EXTENSION] RULES.md D2542, D2546. A session reads the
/// thread's CPU time for its first two statements, on a system that tells
/// it, and then for about one statement a second, so of many quick runs
/// few are read. On a system that tells none, no call reads it and
/// CPU_MICROS is the null value.
#[test]
fn the_cpu_clock_is_read_of_few_statements() {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER)").unwrap();
    let s = db.session("APP");
    rows(&s, "SELECT K AS A FROM T").unwrap();
    rows(&s, "SELECT K AS B FROM T").unwrap();
    let first = if cfg!(target_os = "linux") { "1,TRUE" } else { "0,FALSE" };
    assert_eq!(spent(&s, "CPU_CALLS, CPU_MICROS IS NOT NULL", "SELECT K AS A"), first, "the first read");
    assert_eq!(spent(&s, "CPU_CALLS, CPU_MICROS IS NOT NULL", "SELECT K AS B"), first, "the second read");
    for _ in 0..200 {
        rows(&s, "SELECT K AS C FROM T").unwrap();
    }
    assert_eq!(spent(&s, "CPU_CALLS < 50, CALLS", "SELECT K AS C"), "TRUE,200", "few of many");
}

/// The CPU time this thread has run, in nanoseconds, as the scheduler
/// counts it, on Linux.
fn thread_cpu() -> i64 {
    let line = std::fs::read_to_string("/proc/thread-self/schedstat").unwrap();
    line.split_whitespace().next().unwrap().parse::<i64>().unwrap()
}

/// The scheduler's tick, in nanoseconds, the most the thread's CPU time
/// moves by at once while it spins reading it for `TICK_SPIN` of its CPU.
/// The scheduler adds a running thread's time at its tick and as it
/// switches the thread out, so no move is longer, and a thread that runs
/// a whole tick moves by one. A loaded machine switches it out often, so
/// a spin of a few moves may see none whole, and the spin is of CPU long
/// enough to see many ticks however often it is switched.
fn tick() -> i64 {
    let (first, mut most) = (thread_cpu(), 0);
    let mut last = first;
    while last - first < TICK_SPIN {
        let now = thread_cpu();
        most = most.max(now - last);
        last = now;
    }
    most
}

/// The CPU time `tick` spins for, in nanoseconds, five ticks of the
/// slowest scheduler, of 100 a second, and fifty of a scheduler of 1,000.
const TICK_SPIN: i64 = 50_000_000;

/// The most the estimate may differ from the thread's CPU by, in
/// hundredths of it.
const ESTIMATE_PERCENT: i64 = 25;

/// The fewest calls the estimate rests on.
const ESTIMATE_READ: i64 = 400;

/// The ticks the CPU of the calls read must span. The scheduler counts a
/// call far shorter than a tick whole or not at all, so the time read of
/// calls of `d` in all differs from their CPU by a share of about the
/// square root of a tick over `d`, a 32nd of it at 1,024 ticks, and 25% is
/// eight times that.
const READ_TICKS: i64 = 1_024;

/// The statements in the mean of the countdown to each call read, so
/// about a third of the calls are read.
const ESTIMATE_EVERY: u32 = 3;

/// The rounds of the workload run beside the one read, between the turns
/// of the one read, and the rounds of each of those turns, a few tens of
/// milliseconds each.
const ROUNDS: (u32, u32) = (16, 48);

/// A database of a table T of 4,096 rows, its sessions reading the CPU
/// clock once in each `every`, on average, and a session of it.
fn metered(every: Duration) -> (Database, Session) {
    let db = Database::new();
    db.set_cpu_every(every).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, V INTEGER)").unwrap();
    let s = db.session("APP");
    s.run("INSERT INTO T VALUES (1, 1)").unwrap();
    for n in [1, 2, 4, 8, 16, 32, 64, 128, 256, 512, 1_024, 2_048] {
        s.run(&format!("INSERT INTO T SELECT K + {n}, V + 1 FROM T")).unwrap();
    }
    s.commit().unwrap();
    rows(&s, "SELECT COUNT(*) FROM T").unwrap();
    (db, s)
}

/// Runs `rounds` rounds of the workload through `s`, a query of one row
/// and a query of every row in turn, and gives the statements it ran.
fn workload(s: &Session, rounds: u32) -> u32 {
    for _ in 0..rounds {
        rows(s, "SELECT V FROM T WHERE K = 7").unwrap();
        rows(s, "SELECT SUM(V * V) FROM T WHERE V > -1").unwrap();
    }
    rounds * 2
}

/// The sums of CPU_MICROS, CPU_CALLS and CALLS of the workload's
/// statements, as `s` reads them.
fn estimated(s: &Session) -> [i64; 3] {
    let read = "SELECT SUM(CPU_MICROS), SUM(CPU_CALLS), SUM(CALLS) FROM INFORMATION_SCHEMA.STATEMENT_STATISTICS \
                WHERE STATEMENT_TEXT LIKE 'SELECT V FROM T WHERE K%' OR STATEMENT_TEXT LIKE 'SELECT SUM%WHERE V%'";
    let counts: Vec<i64> = one(s, read).split(',').map(|n| n.parse().unwrap()).collect();
    counts.try_into().unwrap()
}

/// Verifies: [EXTENSION] RULES.md D2546, D2547, D4220. Of a workload
/// alternating a query of one row with a query of every row, its session
/// reading the clock for some statements alone, at least `ESTIMATE_READ`
/// of them and fewer than half, CPU_MICROS of a call, the sum of each
/// statement's sampled time scaled by its calls, is within
/// `ESTIMATE_PERCENT` of the CPU the thread ran for each call of the same
/// workload run beside it by a session that reads no clock, as the
/// scheduler counts it. A sampling biased to one kind of statement would
/// miss it by that kind's share, and a call read that counted its reads'
/// cost would miss it by that cost. The CPU of the session read is not the
/// measure, as its calls read pay for their reads, which the estimate
/// leaves out. The two run in turns, so each meets the load the other
/// does. Before each turn of the session read, the clock is set to be
/// read about once in `ESTIMATE_EVERY` statements, by the time its turn
/// before took with the turn beside it, as the session's rate counts the
/// time between its turns, so a machine loaded unevenly reads a share of
/// it near that however fast the build is. The run lasts until the time
/// read spans `READ_TICKS` of the scheduler's ticks, so the estimate is as
/// close on a loaded machine as on an idle one, the thread's CPU and not
/// the wall's time being what it counts. The table is large enough that
/// a call's work outweighs what the test and the session do around it,
/// which no span counts.
/// Regression test (R-TEST-7). A call read counted what its reads of the
/// clock cost, and the test compared the estimate with the thread's CPU
/// of a run of a fixed time, so it failed where load moved its share.
#[test]
fn the_cpu_estimate_tracks_the_threads_cpu() {
    if !cfg!(target_os = "linux") {
        return;
    }
    let tick = tick();
    let (read_db, read) = metered(Duration::from_millis(1));
    let (_beside_db, beside) = metered(Duration::from_secs(3_600));
    let (mut ran, mut statements, mut every) = (0_i64, 0_i64, None);
    let [estimate, sampled, calls] = loop {
        let (began, before) = (Instant::now(), thread_cpu());
        let n = workload(&beside, ROUNDS.0);
        ran += thread_cpu() - before;
        statements += i64::from(n);
        read_db.set_cpu_every(every.unwrap_or(began.elapsed() * ESTIMATE_EVERY / n)).unwrap();
        let n = workload(&read, ROUNDS.1);
        let [estimate, sampled, calls] = estimated(&read);
        every = Some(began.elapsed() * ESTIMATE_EVERY / n);
        if sampled >= ESTIMATE_READ && estimate * sampled * 1_000 >= READ_TICKS * tick * calls {
            break [estimate, sampled, calls];
        }
    };
    let shown = format!("{estimate} µs of {calls} calls, {sampled} read, {ran} ns of {statements} beside, a tick of {tick} ns");
    assert!(sampled * 2 < calls, "fewer than half read: {shown}");
    let (estimate, ran) = (estimate * 1_000 * statements, ran * calls);
    assert!((estimate - ran).abs() * 100 <= ran * ESTIMATE_PERCENT, "estimated {shown}");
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

/// Verifies: [EXTENSION] RULES.md D2550, D57, D2683. A following database
/// opened again in place keeps when its statements' tallies and its
/// tables' counts began, as it keeps the tallies, though its clock has
/// moved on. Its tables' activity counts from 0 again, and TABLE_ACTIVITY
/// tells they began as it was opened again.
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
    let activity = "SELECT SCANS, COUNTING_SINCE FROM INFORMATION_SCHEMA.TABLE_ACTIVITY WHERE TABLE_NAME = 'T'";
    assert_eq!(rows(&s, activity).unwrap(), [format!("1,{}", shown_at(5))], "begun again as it was opened");
}
