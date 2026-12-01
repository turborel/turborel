//! A database of the open-time benchmark made, or grown, to a size, then
//! closed cleanly. It is filled in rounds. Each round adds a batch to each
//! table, from rows drawn of the round's number, and commits. Several
//! sessions take rounds at once. A note beside the directory keeps the
//! rounds done, so a later run takes on from there.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use turborel::db::{Database, MethodMended, OpenOptions, Opened, RecoveryReport, Session};
use turborel::error::Code;
use turborel::params::Load;
use turborel::storage::lanes::Lanes;
use turborel::value::{Decimal, Value};

use super::benches::harness::{note, on_threads};
use super::rows;

/// The schema, and the user who owns it.
const OWNER: &str = "OT";
/// The definitions, made once, as the database is created.
const DEFINITIONS: [&str; 12] = [
    "CREATE TABLE ORDERS (O_ID BIGINT PRIMARY KEY, O_CUSTOMER INTEGER NOT NULL, O_PLACED DATE NOT NULL, \
     O_STATUS CHAR(1) NOT NULL, O_TOTAL DECIMAL(12, 2) NOT NULL, O_NOTE VARCHAR(160))",
    "CREATE INDEX ORDERS_CUSTOMER ON ORDERS (O_CUSTOMER)",
    "CREATE INDEX ORDERS_PLACED ON ORDERS (O_PLACED, O_STATUS)",
    "CREATE INDEX ORDERS_NOTE ON ORDERS (O_NOTE) USING HASH",
    "CREATE TABLE EVENTS (E_ID BIGINT NOT NULL, E_AT TIMESTAMP NOT NULL, E_USER INTEGER NOT NULL, E_KIND SMALLINT NOT NULL, \
     E_VALUE DOUBLE PRECISION, E_PAGE VARCHAR(200)) USING columnstore WITH (COLUMNSTORE.ORDER = 'E_AT', COLUMNSTORE.LOAD = 'GROUPS')",
    "CREATE TABLE DOCS (D_ID BIGINT PRIMARY KEY, D_TITLE VARCHAR(100), D_BODY VARCHAR(4000))",
    "CREATE INDEX DOCS_BODY ON DOCS (D_BODY) USING FULLTEXT",
    "CREATE TABLE ITEMS (I_ID BIGINT PRIMARY KEY, I_NAME VARCHAR(60), I_EMBED VECTOR(64))",
    "CREATE VECTOR INDEX ITEMS_DISK ON ITEMS (I_EMBED) WITH (TYPE = 'DISKANN', METRIC = 'EUCLIDEAN')",
    "CREATE TABLE TAGS (T_ID BIGINT PRIMARY KEY, T_EMBED VECTOR(16))",
    "CREATE VECTOR INDEX TAGS_HNSW ON TAGS (T_EMBED) USING HNSW",
    "CREATE VECTOR INDEX TAGS_IVF ON TAGS (T_EMBED) WITH (TYPE = 'IVF', METRIC = 'EUCLIDEAN')",
];
/// A table filled, its INSERT of a parameter a column, the rows a round
/// adds to it, and what makes them.
type Filled = (&'static str, usize, fn(u64, usize) -> Lanes);
/// The tables filled, a round at a time. The orders and events take most
/// of a round's bytes. The documents, items and tags are fewer, as each of
/// their rows costs far more to index, a document's words and a vector's
/// place in its graph, than its bytes, so a round is not held up by them
/// and the database still holds an index of each kind of a size of its
/// own.
const FILLED: [Filled; 5] = [
    ("INSERT INTO ORDERS VALUES (?, ?, ?, ?, ?, ?)", 32_768, rows::orders),
    ("INSERT INTO EVENTS VALUES (?, ?, ?, ?, ?, ?)", 65_536, rows::events),
    ("INSERT INTO DOCS VALUES (?, ?, ?)", 256, rows::docs),
    ("INSERT INTO ITEMS VALUES (?, ?, ?)", 128, rows::items),
    ("INSERT INTO TAGS VALUES (?, ?)", 64, rows::tags),
];
/// Each filled table's key, by which a unit after a crash finds the
/// rounds recovery kept.
const KEYS: [(&str, &str); 5] = [("ORDERS", "O_ID"), ("EVENTS", "E_ID"), ("DOCS", "D_ID"), ("ITEMS", "I_ID"), ("TAGS", "T_ID")];
/// The sessions that fill it at once.
const THREADS: usize = 4;
/// The buffer pool and memory budget a load is given, enough for the
/// indexes' upper levels and the vector indexes' builds.
const POOL_BYTES: i128 = 2 << 30;
const BUDGET_BYTES: i128 = 8 << 30;

fn number(n: i128) -> Value {
    Value::Exact(Decimal::new(n, 0))
}

/// The note beside `dir` of the rounds it holds.
fn note_of(dir: &Path) -> PathBuf {
    let mut name = dir.file_name().unwrap().to_os_string();
    name.push(".rounds");
    dir.with_file_name(name)
}

/// The bytes of the files under `dir`.
pub fn bytes_in(dir: &Path) -> u64 {
    std::fs::read_dir(dir).map_or(0, |entries| {
        entries
            .filter_map(Result::ok)
            .map(|e| match e.metadata() {
                Ok(m) if m.is_dir() => bytes_in(&e.path()),
                Ok(m) => m.len(),
                Err(_) => 0,
            })
            .sum()
    })
}

/// The database in `dir`, opened as a load is, with no sync of its log.
fn opened(dir: &Path) -> Database {
    let db = Database::new();
    db.set_setting("MEMORY.BUDGET_BYTES", &number(BUDGET_BYTES)).unwrap();
    db.set_setting("STORAGE.POOL_BYTES", &number(POOL_BYTES)).unwrap();
    db.set_setting("LOG.DURABILITY", &Value::Char("NONE".into())).unwrap();
    db.set_setting("SERVER.TRUST_LOCAL", &Value::Char("ON".into())).ok();
    let fs = db.file_system().unwrap();
    let began = Instant::now();
    if let Opened::Recovered(report) = db.open_files(&fs, dir, &OpenOptions::default()).unwrap() {
        recovered(&report, &db.mended_on_open(), began.elapsed());
    }
    db.set_setting("LOG.COMMIT_SYNC", &Value::Char("OFF".into())).unwrap();
    db
}

/// Notes what recovery did in `took`, as `report` tells it, each phase and
/// what of it went to decoding, taking back and reading, and the entries
/// mending added to each index method and the time its workers took, as
/// `mended` tells.
fn recovered(report: &RecoveryReport, mended: &[MethodMended], took: Duration) {
    let (p, ms) = (report.phases, |d: Duration| d.as_secs_f64() * 1000.0);
    note(&format!(
        concat!(
            "   recovered in {:.0} ms, {} records, {} redone, {} undone;",
            " catalog {:.0} ms, replay {:.0} ms, mend {:.0} ms, rebuild {:.0} ms, image {:.0} ms"
        ),
        ms(took),
        report.records,
        report.redone,
        report.undone,
        ms(p.catalog),
        ms(p.replay),
        ms(p.mend),
        ms(p.rebuild),
        ms(p.image)
    ));
    note(&format!("   decode {:.0} ms, take back {:.0} ms, current reads {:.0} ms", ms(p.decode), ms(p.take_back), ms(p.reads)));
    for m in mended {
        note(&format!("   mended {}: {} entries added, workers' time {:.0} ms", m.method, m.entries, ms(m.spent)));
    }
}

/// Makes the database in `dir` or grows it, until it holds `target` bytes
/// or `seconds` pass, then closes it cleanly.
pub fn make(dir: &Path, target: u64, seconds: u64) {
    let note_file = note_of(dir);
    let done: u64 = std::fs::read_to_string(&note_file).ok().and_then(|n| n.trim().parse().ok()).unwrap_or(0);
    if done == 0 {
        let _ = std::fs::remove_dir_all(dir);
    }
    std::fs::create_dir_all(dir).unwrap();
    let db = opened(dir);
    let done = if done == 0 { 0 } else { resumed(&db, done) };
    if done == 0 {
        db.schema(&format!("CREATE SCHEMA AUTHORIZATION {OWNER}")).unwrap();
        let s = db.session(OWNER);
        // Each definition in a transaction of its own, as an index
        // statement runs outside one.
        for d in DEFINITIONS {
            s.run(d).unwrap();
            s.commit().unwrap();
        }
    }
    let started = Instant::now();
    let deadline = started.checked_add(Duration::from_secs(seconds)).unwrap_or(started + Duration::from_secs(1 << 32));
    let (next, stop) = (AtomicU64::new(done), AtomicBool::new(bytes_in(dir) >= target));
    let spent = Spent::default();
    on_threads(THREADS, |t| fill(&db, (&next, &stop), (t, deadline), (dir, target), &spent));
    let rounds = next.load(Ordering::Acquire);
    std::fs::write(&note_file, rounds.to_string()).unwrap();
    note(&format!("rounds {done}..{rounds} added in {:.1} s", started.elapsed().as_secs_f64()));
    for ((table, _), [made, loaded]) in KEYS.iter().zip(&spent) {
        let secs = |n: &AtomicU64| n.load(Ordering::Acquire) as f64 / 1e9;
        let (made, loaded) = (secs(made), secs(loaded));
        note(&format!("   {table:<8} rows made in {made:>8.1} s, loaded and committed in {loaded:>8.1} s, of the threads' time"));
    }
    let maintained = Instant::now();
    db.maintain().unwrap();
    db.set_setting("LOG.DURABILITY", &Value::Char("DATA".into())).unwrap();
    db.close().unwrap();
    note(&format!(
        "maintained and closed in {:.1} s; {} holds {:.2} GiB",
        maintained.elapsed().as_secs_f64(),
        dir.display(),
        bytes_in(dir) as f64 / f64::from(1u32 << 30)
    ));
}

/// Takes rounds on a session of its own until `stop`, past `deadline`, or
/// until `dir` holds `target` bytes, which thread 0 looks at each round.
/// A load locks its table, so each table's batch is committed alone, and
/// a batch or a prepare refused as another session's load holds the
/// table is tried again. Each thread begins its round at a table of its
/// own, so the sessions load different tables at once.
fn fill(
    db: &Database,
    (next, stop): (&AtomicU64, &AtomicBool),
    (t, deadline): (usize, Instant),
    (dir, target): (&Path, u64),
    spent: &Spent,
) {
    let s = db.session(OWNER);
    let inserts: Vec<_> = FILLED
        .iter()
        .map(|(sql, _, _)| {
            let insert = retried(&s, || s.prepare(sql));
            s.commit().unwrap();
            insert
        })
        .collect();
    while !stop.load(Ordering::Acquire) && Instant::now() < deadline {
        let round = next.fetch_add(1, Ordering::AcqRel);
        for n in 0..FILLED.len() {
            let at = (n + t) % FILLED.len();
            let ((_, rows, make), insert) = (&FILLED[at], &inserts[at]);
            let begun = Instant::now();
            let lanes = Arc::new(make(round * *rows as u64, *rows));
            let generated = Instant::now();
            retried(&s, || s.execute_prepared_lanes(insert, Arc::clone(&lanes), Load::Alone));
            s.commit().unwrap();
            spent[at][0].fetch_add(nanos(generated - begun), Ordering::AcqRel);
            spent[at][1].fetch_add(nanos(generated.elapsed()), Ordering::AcqRel);
        }
        if t == 0 && bytes_in(dir) >= target {
            stop.store(true, Ordering::Release);
        }
    }
}

/// What `call` gives, tried again while it is refused as another
/// session's load holds its table. Preparing locks the tables it names as
/// running does, so either may be refused under no-wait locking.
fn retried<T>(s: &Session, call: impl Fn() -> turborel::error::Result<T>) -> T {
    loop {
        match call() {
            Ok(made) => return made,
            Err(e) => {
                assert!(e.code == Code::Conflict, "{e:?}");
                s.rollback().unwrap();
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }
}

/// Of each filled table, the threads' time making its rows and loading
/// them, in nanoseconds, so a unit's log says where its time went.
type Spent = [[AtomicU64; 2]; 5];

fn nanos(d: Duration) -> u64 {
    u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)
}

/// The round after the last any table holds, at least `noted`. A unit
/// stopped by a crash leaves rounds past its note, which recovery keeps,
/// so the next takes up after them, not over them.
fn resumed(db: &Database, noted: u64) -> u64 {
    let s = db.session(OWNER);
    let mut next = noted;
    for ((table, key), (_, rows, _)) in KEYS.iter().zip(&FILLED) {
        let mut c = s.open_cursor(&format!("SELECT MAX({key}) FROM {table}")).unwrap();
        let most = c.fetch().unwrap().and_then(|r| r.first().and_then(|v| v.to_string().trim().parse::<u64>().ok()));
        if let Some(most) = most {
            next = next.max(most / *rows as u64 + 1);
        }
    }
    drop(s);
    if next != noted {
        note(&format!("   rounds up to {next} were kept past the note of {noted}, as recovery left them"));
    }
    next
}

/// The indexes the definitions name, each checked against its table.
const INDEXES: [&str; 7] = ["ORDERS_CUSTOMER", "ORDERS_PLACED", "ORDERS_NOTE", "DOCS_BODY", "ITEMS_DISK", "TAGS_HNSW", "TAGS_IVF"];

/// Opens the database in `dir`, recovering it if it must, checks each index
/// the definitions name against its table (`Database::index_consistency`),
/// and closes it.
pub fn check(dir: &Path) {
    let db = opened(dir);
    for name in INDEXES {
        let began = Instant::now();
        let took = || began.elapsed().as_secs_f64();
        match db.index_consistency(name) {
            Ok(c) => {
                let whole = if c.whole() { "whole" } else { "NOT WHOLE" };
                let by = if c.by_key { "key and row" } else { "row" };
                let counts = format!("{} entries, {} rows, {} stale, {} missing", c.entries, c.rows, c.stale, c.missing);
                note(&format!("{name}: {counts}, by {by}, {whole}, in {:.1} s", took()));
            }
            Err(e) => note(&format!("{name}: not checked, {e}")),
        }
    }
    db.close().unwrap();
}
