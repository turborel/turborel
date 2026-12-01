//! A database closed cleanly opens reading as much whatever it holds, and
//! each structure it did not read as it opened answers its first use as
//! one read at once would (RULES.md D1495, D1496, D1497). Its vector
//! indexes are opened on first use or by the maintenance job, which races
//! queries, writes and a close here.

use std::sync::Arc;

use turborel::db::{Database, OpenOptions, Session};
use turborel::threads::JobPolicy;

use crate::common::measured::MeasuredFileSystem;
use crate::common::{Scratch, os, rows};

/// The dimensions of the vectors.
const DIMS: u64 = 8;
/// The rows the smaller database holds. The larger holds `GROWN` times as
/// many.
const ROWS: u64 = 1500;
/// How many times more rows the larger database holds.
const GROWN: u64 = 4;
/// Reads an open may make more of the larger database, of pages whose
/// count grows with the log of the rows, the trees' roots below them.
const SLACK: u64 = 4;

/// The vector columns, each indexed by one method.
const INDEXED: [(&str, &str); 3] = [("A", "diskann"), ("B", "hnsw"), ("E", "ivf")];

/// SplitMix64's output of `x`, a seeded test value.
fn mixed(x: u64) -> u64 {
    let mut z = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// The vector of row `id`, of `DIMS` coordinates in [0, 100).
fn vector_of(id: u64) -> String {
    let coordinates: Vec<String> = (0..DIMS).map(|d| format!("{}", mixed(id * DIMS + d) % 100)).collect();
    format!("TO_VECTOR('[{}]', {DIMS}, 'FLOAT32')", coordinates.join(","))
}

/// Inserts rows `from..to` into S.T, committed.
fn insert(s: &Session, (from, to): (u64, u64)) {
    for start in (from..to).step_by(250) {
        let values: Vec<String> = (start..to.min(start + 250))
            .map(|i| {
                let v = vector_of(i);
                format!("({i}, {v}, {v}, {v}, 'word{} text', {})", i % 50, i % 10)
            })
            .collect();
        s.run(&format!("INSERT INTO T VALUES {}", values.join(","))).unwrap();
    }
    s.commit().unwrap();
}

/// Rows of a frozen group of S.K.
const GROUP: u64 = 2048;
/// Groups of S.K in the smaller database. Each group's summary holds two
/// texts of `WIDE` characters, its least and its greatest, so its
/// directory spans a few pages, and `GROWN` times as many in the larger.
const GROUPS: u64 = 3;
const WIDE: usize = 3000;

/// Inserts `groups` groups' worth of rows into S.K, committed. The first
/// row of each group holds its least text and the second its greatest,
/// both wide.
fn insert_grouped(s: &Session, groups: u64) {
    let (least, greatest) = (format!("A{}", "a".repeat(WIDE - 1)), "z".repeat(WIDE));
    for start in (0..groups * GROUP).step_by(256) {
        let values: Vec<String> = (start..start + 256)
            .map(|i| match i % GROUP {
                0 => format!("({i}, '{least}')"),
                1 => format!("({i}, '{greatest}')"),
                _ => format!("({i}, 'b{i}')"),
            })
            .collect();
        s.run(&format!("INSERT INTO K VALUES {}", values.join(","))).unwrap();
    }
    s.commit().unwrap();
}

/// A database of files at `dir`, the jobs run only when asked.
fn opened(fs: &Arc<dyn turborel::disk::io::FileSystem>, dir: &std::path::Path) -> Database {
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.open_files(fs, dir, &OpenOptions::default()).unwrap();
    db
}

/// Makes at `dir` a database of S.T of `n` rows, its row store keyed and
/// indexed, by text, and by each vector index method, and of S.K, of the
/// column store, its rows frozen in `GROUPS` groups for each `ROWS` of
/// `n`. It is maintained and closed.
fn made(dir: &std::path::Path, n: u64) {
    let db = opened(&os(), dir);
    let vectors = "A VECTOR(8, FLOAT32), B VECTOR(8, FLOAT32), E VECTOR(8, FLOAT32)";
    db.schema(&format!(
        "CREATE SCHEMA AUTHORIZATION S CREATE TABLE T (ID INTEGER PRIMARY KEY, {vectors}, D VARCHAR(40), C INTEGER) \
         CREATE TABLE K (ID INTEGER, W VARCHAR({WIDE})) USING columnstore WITH (COLUMNSTORE.GROUP_ROWS = {GROUP})"
    ))
    .unwrap();
    let s = db.session("S");
    insert(&s, (0, n));
    insert_grouped(&s, GROUPS * n.div_euclid(ROWS));
    let methods = INDEXED.map(|(c, m)| format!("CREATE INDEX T_{c} ON T ({c}) USING {m} WITH ({}.METRIC = EUCLIDEAN)", m.to_uppercase()));
    for index in ["CREATE INDEX T_C ON T (C)".to_owned(), "CREATE INDEX T_D ON T (D) USING FULLTEXT".to_owned()].iter().chain(&methods) {
        s.run(index).unwrap();
        s.commit().unwrap();
    }
    drop(s);
    db.maintain().unwrap();
    db.close().unwrap();
}

/// The reads and bytes read of opening the database at `dir`.
fn open_reads(dir: &std::path::Path) -> (u64, u64) {
    let measured = MeasuredFileSystem::new(Box::new(turborel::disk::io::OsFileSystem));
    let stats = measured.stats();
    let fs: Arc<dyn turborel::disk::io::FileSystem> = Arc::new(measured);
    let before = stats.snapshot();
    let db = opened(&fs, dir);
    let read = stats.snapshot().since(&before);
    db.close().unwrap();
    (read.reads, read.bytes_read)
}

/// Verifies: [DESIGN] RULES.md D1495, D1496, D1497. A database closed
/// cleanly opens with as many reads of `GROWN` times the rows as of the
/// rows, but for the few pages of trees grown a level. Its vector indexes,
/// one of each method, are read on first use, its zones a segment at a
/// time, and its directory of frozen groups on first use, so the open
/// reads no more as they grow. The first scan of the frozen groups finds
/// each. A regression test (R-TEST-7), it fails if an open reads a vector
/// index or a directory of groups whole.
#[test]
fn a_clean_open_reads_as_much_however_many_rows() {
    let scratch = Scratch::new("open-bounded");
    let (small, large) = (scratch.path("small"), scratch.path("large"));
    made(&small, ROWS);
    made(&large, ROWS * GROWN);
    let (few, many) = (open_reads(&small), open_reads(&large));
    eprintln!("open reads: {few:?} of {ROWS} rows, {many:?} of {} rows", ROWS * GROWN);
    assert!(many.0 <= few.0 + SLACK, "reads {} against {}", many.0, few.0);
    assert!(many.1 <= few.1 + SLACK * 65_536, "bytes {} against {}", many.1, few.1);
    let db = opened(&os(), &large);
    let s = db.session("S");
    let wide = "SELECT COUNT(*) FROM K WHERE W >= 'z' OR W < 'B'";
    assert_eq!(rows(&s, wide).unwrap(), [(2 * GROUPS * GROWN).to_string()], "each group's least and greatest");
    drop(s);
    db.close().unwrap();
}

/// The rows nearest row `n`'s vector of each vector index, as FETCH
/// APPROX answers, by index.
fn nearest(s: &Session, n: u64) -> Vec<Vec<String>> {
    INDEXED
        .iter()
        .map(|(c, _)| {
            let sql = format!("SELECT ID FROM T ORDER BY L2_DISTANCE({c}, {}) FETCH APPROX FIRST 5 ROWS ONLY", vector_of(n));
            rows(s, &sql).unwrap()
        })
        .collect()
}

/// The first of each index's rows `nearest` gives.
fn firsts(found: &[Vec<String>]) -> Vec<Option<String>> {
    found.iter().map(|rows| rows.first().cloned()).collect()
}

/// Verifies: [DESIGN] RULES.md D1495. A vector index reopened answers its
/// first query, before the maintenance job opened it, as it did before it
/// was closed, its row found first. A write before any query reaches it,
/// and its row is found next.
#[test]
fn a_vector_index_answers_its_first_use_as_before_it_closed() {
    let scratch = Scratch::new("open-first-use");
    let dir = scratch.path("db");
    made(&dir, ROWS);
    let before = {
        let db = opened(&os(), &dir);
        let found = nearest(&db.session("S"), 7);
        db.close().unwrap();
        found
    };
    let db = opened(&os(), &dir);
    let s = db.session("S");
    assert_eq!(nearest(&s, 7), before, "the first use answers as before");
    drop(s);
    db.close().unwrap();
    let db = opened(&os(), &dir);
    let s = db.session("S");
    let v = vector_of(7);
    s.run(&format!("INSERT INTO T VALUES (90001, {v}, {v}, {v}, 'new', 1)")).unwrap();
    s.commit().unwrap();
    for (c, method) in INDEXED {
        let found = rows(&s, &format!("SELECT ID FROM T ORDER BY L2_DISTANCE({c}, {v}) FETCH APPROX FIRST 2 ROWS ONLY")).unwrap();
        assert!(found.contains(&"90001".to_owned()) && found.contains(&"7".to_owned()), "{method}: {found:?}");
    }
    drop(s);
    db.close().unwrap();
}

/// Verifies: [DESIGN] RULES.md D1495. The maintenance job opening the
/// vector indexes of a database reopened races queries and writes of
/// other sessions. Each query answers as before the close, and each write
/// is kept. Reopened, a close races the job, and the database opens again
/// with every row written, each index answering as before.
#[test]
fn the_maintenance_open_races_queries_writes_and_a_close() {
    const WRITERS: u64 = 2;
    const WRITES: u64 = 20;
    let scratch = Scratch::new("open-warm-race");
    let dir = scratch.path("db");
    made(&dir, ROWS);
    let before = {
        let db = opened(&os(), &dir);
        let found = firsts(&nearest(&db.session("S"), 11));
        db.close().unwrap();
        found
    };
    let db = opened(&os(), &dir);
    std::thread::scope(|scope| {
        let (db, before) = (&db, &before);
        scope.spawn(move || db.run_due().unwrap());
        for w in 0..WRITERS {
            scope.spawn(move || {
                let s = db.session("S");
                for n in 0..WRITES {
                    let (id, v) = (100_000 + w * 1000 + n, vector_of(5_000_000 + w * 1000 + n));
                    s.run(&format!("INSERT INTO T VALUES ({id}, {v}, {v}, {v}, 'raced', 2)")).unwrap();
                    s.commit().unwrap();
                }
            });
        }
        scope.spawn(move || {
            let s = db.session("S");
            (0..5).for_each(|_| assert_eq!(&firsts(&nearest(&s, 11)), before));
        });
    });
    db.close().unwrap();
    let db = opened(&os(), &dir);
    std::thread::scope(|scope| {
        let db = &db;
        let warm = scope.spawn(move || db.run_due());
        let closed = db.close();
        drop(warm.join().unwrap());
        if closed.is_err() {
            db.close().unwrap();
        }
    });
    let again = opened(&os(), &dir);
    let s = again.session("S");
    assert_eq!(rows(&s, "SELECT COUNT(*) FROM T WHERE D = 'raced'").unwrap(), [(WRITERS * WRITES).to_string()]);
    assert_eq!(firsts(&nearest(&s, 11)), before);
    drop(s);
    again.close().unwrap();
}
