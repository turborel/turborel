//! Graph indexes the same on every copy (RULES.md D1584). The primary logs
//! each change its HNSW and DiskANN indexes make of their links, and a
//! database following its log applies them and makes none of its own, so
//! two followers hold the primary's graph, its fingerprint and its count of
//! changes alike. That holds for a build on one thread or four beside
//! writers that insert, delete, roll back and roll back to a savepoint, for
//! a crash and its recovery, even one after an insert's changes were logged
//! and before its commit, and for a restore.

use std::sync::Arc;
use std::thread;

use turborel::clock::FixedClock;
use turborel::db::backup::BackupOptions;
use turborel::db::{Database, OpenOptions, Opened, Session, Standby};
use turborel::log::record::Record;
use turborel::log::{Log, Lsn, MemoryLog};
use turborel::threads::JobPolicy;
use turborel::value::{Decimal, Value};

use crate::backups::{dir_target, options, restored};
use crate::common::{Scratch, after_crash, rows};

mod begun;
mod built;
mod cut;
mod hybrid;
mod loaded;
mod synced;
mod unfollowed;

/// The tag of a record of changes of an index's structure.
const LINKED: u8 = 30;

/// The graph methods whose links are logged.
const METHODS: [&str; 2] = ["hnsw", "diskann"];

/// A vector of 8 dimensions of row `n`, near one of 8 centres.
fn vector(n: u64) -> String {
    let unit = |seed: u64| {
        let x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (seed >> 7);
        f64::from(u32::try_from(x >> 40).unwrap()) / 16_777_216.0
    };
    let parts: Vec<String> = (0..8).map(|d| format!("{:.2}", unit((n % 8) * 131 + d) * 10.0 + unit(n * 977 + d) * 2.0)).collect();
    format!("TO_VECTOR('[{}]', 8, 'FLOAT32')", parts.join(","))
}

/// Rows `from..to` of S.T inserted through `s`, committed.
fn insert(s: &Session, (from, to): (u64, u64)) {
    for start in (from..to).step_by(100) {
        let values: Vec<String> = (start..to.min(start + 100)).map(|n| format!("({n}, {})", vector(n))).collect();
        s.run(&format!("INSERT INTO T VALUES {}", values.join(","))).unwrap();
    }
    s.commit().unwrap();
}

/// Sets `db` to build on `degree` threads of small morsels.
fn on_threads(db: &Database, degree: i64) {
    for (name, n) in [("EXECUTOR.WORKERS", 4), ("EXECUTOR.DEGREE", degree), ("EXECUTOR.MORSEL_ROWS", 64), ("EXECUTOR.PARALLEL_MIN_ROWS", 0)]
    {
        db.set_setting(name, &Value::Exact(Decimal::new(i128::from(n), 0))).unwrap();
    }
}

/// The schema S of table T, 1,000 rows in it, in `db`.
fn filled(db: &Database, degree: i64) {
    db.set_job_policy(JobPolicy::Manual).unwrap();
    on_threads(db, degree);
    db.schema("CREATE SCHEMA AUTHORIZATION S CREATE TABLE T (N INTEGER, V VECTOR(8, FLOAT32))").unwrap();
    insert(&db.session("S"), (0, 1_000));
}

/// The tries a writer makes of a change a build refuses.
const TRIES: usize = 1_000;

/// Runs `sql` through `s` and commits it, or rolls it back if `undone`, or
/// rolls back to a savepoint taken before it if `partly`, again while a
/// build refuses it.
fn ended(s: &Session, sql: &str, (undone, partly): (bool, bool)) {
    for _ in 0..TRIES {
        let saved = !partly || s.run("SAVEPOINT P").is_ok();
        if saved && s.run(sql).is_ok() && (!partly || s.run("ROLLBACK TO SAVEPOINT P").is_ok()) {
            let end = if undone { s.run("ROLLBACK").map(|_| ()) } else { s.commit() };
            if end.is_ok() {
                return;
            }
        }
        s.run("ROLLBACK").unwrap();
    }
    panic!("{sql} never ends");
}

/// The changes writer `n` of two makes, each a transaction: rows inserted
/// past the first 1,000, every fifth batch rolled back, every seventh
/// rolled back to a savepoint, and some deleted.
fn changes(n: u64) -> Vec<(String, (bool, bool))> {
    let batch = |start: u64| (start..start + 20).map(|k| format!("({k}, {})", vector(k))).collect::<Vec<_>>().join(",");
    let mut out: Vec<(String, (bool, bool))> =
        (0..30_u64).map(|b| (format!("INSERT INTO T VALUES {}", batch(1_000 + (b * 2 + n) * 20)), (b % 5 == 4, b % 7 == 6))).collect();
    out.extend(
        (0..3_u64).map(|b| (format!("DELETE FROM T WHERE N >= {} AND N < {}", (b * 2 + n) * 100, (b * 2 + n) * 100 + 30), (false, false))),
    );
    out
}

/// Index T_V of `method` on S.T built in `db` while two writers make their
/// changes, then its maintenance done.
fn built_beside(db: &Database, method: &str) {
    thread::scope(|scope| {
        for n in 0..2 {
            scope.spawn(move || {
                let s = db.session("S");
                for (sql, end) in changes(n) {
                    ended(&s, &sql, end);
                }
            });
        }
        let s = db.session("S");
        s.run(&format!("CREATE INDEX T_V ON T (V) USING {method}")).unwrap();
        s.commit().unwrap();
    });
    db.maintain().unwrap();
}

/// A database following another's log, its background work run only when
/// asked.
fn following() -> Database {
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.set_log(Arc::new(MemoryLog::new())).unwrap();
    db
}

/// Gives `follower` the records of `log` from `from` and has it do its
/// maintenance. Where the log ends.
fn replayed(follower: &Database, log: &MemoryLog, from: Lsn) -> Lsn {
    Standby::replay(follower, &mut log.read_from(from)).unwrap();
    follower.maintain().unwrap();
    log.end()
}

/// The nearest rows of four queries through `db`.
fn answers(db: &Database) -> Vec<Vec<String>> {
    let s = db.session("S");
    let asked = |q: u64| format!("SELECT N FROM T ORDER BY VECTOR_DISTANCE(V, {}, 'EUCLIDEAN') FETCH APPROX FIRST 10 ROWS ONLY", vector(q));
    let found = (0..4).map(|q| rows(&s, &asked(q * 7_919 + 1_000_003)).unwrap()).collect();
    s.commit().unwrap();
    found
}

/// Verifies: [DESIGN] RULES.md D1584, D1565, D1567, D57. For each graph
/// method, built on one thread and on four beside two writers that insert,
/// delete, roll back and roll back to a savepoint, two databases following
/// the primary's log hold its graph: the same count of changes, the same
/// fingerprint, and the same answers. Grown and maintained, the primary's
/// changes reach them again. The log holds records of the links.
#[test]
fn two_followers_hold_the_primarys_graph() {
    for method in METHODS {
        for degree in [1, 4] {
            let log = Arc::new(MemoryLog::new());
            let primary = Database::new();
            primary.set_log(Arc::clone(&log) as Arc<dyn Log>).unwrap();
            filled(&primary, degree);
            built_beside(&primary, method);
            let (a, b) = (following(), following());
            let at = replayed(&a, &log, Lsn(0));
            replayed(&b, &log, Lsn(0));
            let stamp = primary.linked_stamp("T_V").unwrap();
            assert!(stamp.0.is_some_and(|seq| seq > 0), "{method} {degree}: {stamp:?}");
            assert_eq!(a.linked_stamp("T_V").unwrap(), stamp, "{method} {degree}");
            assert_eq!(b.linked_stamp("T_V").unwrap(), stamp, "{method} {degree}");
            assert_eq!(answers(&a), answers(&primary), "{method} {degree}");
            insert(&primary.session("S"), (5_000, 6_000));
            primary.session("S").run("DELETE FROM T WHERE N >= 5000 AND N < 5300").unwrap();
            primary.session("S").commit().unwrap();
            primary.maintain().unwrap();
            replayed(&a, &log, at);
            replayed(&b, &log, at);
            let grown = primary.linked_stamp("T_V").unwrap();
            assert_eq!((a.linked_stamp("T_V").unwrap(), b.linked_stamp("T_V").unwrap()), (grown, grown), "{method} {degree}");
            assert_eq!(answers(&b), answers(&primary), "{method} {degree}");
            let kinds: Vec<u8> = log.read_from(Lsn(0)).map(|r| kind(&r.unwrap().1)).collect();
            assert!(kinds.contains(&LINKED), "{method} {degree}");
        }
    }
}

/// The kind of the record `bytes` holds.
fn kind(bytes: &[u8]) -> u8 {
    Record::decode(bytes, &Database::new().types().unwrap()).unwrap().change.kind()
}

/// A database kept in `dir`, as a crash left it, its checkpoints only when
/// asked, and how it opened.
fn open(dir: &std::path::Path) -> (Database, Opened) {
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.set_setting("CHECKPOINT.AFTER_CHANGES", &Value::Exact(Decimal::new(i128::from(i64::MAX), 0))).unwrap();
    let opened = db.open_files(&after_crash(), dir, &OpenOptions::default()).unwrap();
    (db, opened)
}

/// Verifies: [DESIGN] RULES.md D1584, D25. A database crashed after its
/// graph index was built on four threads beside writers, grown, and given
/// an insert whose changes were logged but never committed, recovered by
/// the replay of its log, holds the graph it held: the same fingerprint
/// and the same answers. The uncommitted row is not found.
#[test]
fn recovery_holds_the_graph_the_crash_left() {
    for method in METHODS {
        let scratch = Scratch::new(&format!("linked-recovered-{method}"));
        let dir = scratch.path("db");
        let (crashed, _) = open(&dir);
        filled(&crashed, 4);
        built_beside(&crashed, method);
        insert(&crashed.session("S"), (5_000, 5_500));
        let open_tx = crashed.session("S");
        open_tx.run(&format!("INSERT INTO T VALUES (9999, {})", vector(3))).unwrap();
        // A commit after syncs the log through the insert's changes.
        insert(&crashed.session("S"), (6_000, 6_001));
        let (stamp, found) = (crashed.linked_stamp("T_V").unwrap(), answers(&crashed));
        let (db, opened) = open(&dir);
        assert!(matches!(opened, Opened::Recovered(_)), "{method}: {opened:?}");
        assert_eq!(db.linked_stamp("T_V").unwrap().1, stamp.1, "{method}");
        assert_eq!(answers(&db), found, "{method}");
        let s = db.session("S");
        assert_eq!(rows(&s, "SELECT N FROM T WHERE N = 9999").unwrap(), Vec::<String>::new(), "{method}");
        drop((s, open_tx, crashed));
    }
}

/// Verifies: [DESIGN] RULES.md D1584, D160. A backup of a database holding
/// a graph index built beside writers restores to a database holding the
/// same graph, by its fingerprint, and answering alike.
#[test]
fn a_restore_holds_the_graph_backed_up() {
    for method in METHODS {
        let scratch = Scratch::new(&format!("linked-restored-{method}"));
        let clock = Arc::new(FixedClock::at(1_000));
        let db = crate::backups::open(&scratch.path("db"), &clock);
        filled(&db, 4);
        built_beside(&db, method);
        let (stamp, found) = (db.linked_stamp("T_V").unwrap(), answers(&db));
        let location = dir_target(&scratch.path("target"));
        db.backup(&BackupOptions { location: location.clone(), ..BackupOptions::default() }).unwrap();
        let back = restored(&options(&scratch.path("back"), &location), &clock);
        assert_eq!(back.linked_stamp("T_V").unwrap().1, stamp.1, "{method}");
        assert_eq!(answers(&back), found, "{method}");
    }
}
