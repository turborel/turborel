//! Unit tests of the work recovery's mending does for each built-in index
//! method (RULES.md D2750, R-TEST-7). The entries a mending compares are
//! counted (`index/visited.rs`), and held not to grow with the rows that
//! share a key, nor with the entries an index holds.

use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use super::{Batch, Wanted};
use crate::catalog::{IndexDesc, QualifiedName};
use crate::db::{Database, OpenOptions, Opened};
use crate::disk::io::FileSystem;
use crate::disk::memory::MemoryFileSystem;
use crate::engine::tree::hints;
use crate::error::Result;
use crate::index::{Entries, Index, Key, KeyOrder, Probe};
use crate::storage::RowId;
use crate::threads::JobPolicy;
use crate::value::{Decimal, Value};

/// An index of the rows `held`, which counts what it is asked, and says
/// it looks up one entry if `one`.
struct Asked {
    held: Mutex<HashSet<RowId>>,
    rows: AtomicUsize,
    holds: AtomicUsize,
    one: bool,
}

impl Asked {
    /// The rows held.
    fn held(&self) -> std::sync::MutexGuard<'_, HashSet<RowId>> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Index for Asked {
    fn insert(&self, _key: Key, row: RowId) -> Result<()> {
        self.held().insert(row);
        Ok(())
    }
    fn remove(&self, _key: &Key, row: RowId) -> Result<()> {
        self.held().remove(&row);
        Ok(())
    }
    fn rows(&self, _key: &Key) -> Result<Vec<RowId>> {
        self.rows.fetch_add(1, Ordering::Relaxed);
        Ok(self.held().iter().copied().collect())
    }
    fn holds_one(&self) -> bool {
        self.one
    }
    fn holds(&self, _key: &Key, row: RowId) -> Result<bool> {
        self.holds.fetch_add(1, Ordering::Relaxed);
        Ok(self.held().contains(&row))
    }
    fn estimate(&self, _probe: &Probe) -> Option<usize> {
        None
    }
    fn search(self: Arc<Self>, _probe: &Probe, _order: KeyOrder) -> Entries {
        Box::new(std::iter::empty())
    }
}

/// The rows `Asked` holds after a batch mends 300 rows of one key, half
/// held before, and how often it was asked `rows` and `holds`.
fn asked(one: bool) -> (usize, usize, usize) {
    let before = (0..300).filter(|r| r % 2 == 0).collect();
    let index = Arc::new(Asked { held: Mutex::new(before), rows: AtomicUsize::new(0), holds: AtomicUsize::new(0), one });
    let as_index: Arc<dyn Index> = Arc::<Asked>::clone(&index);
    let desc = IndexDesc {
        name: "T_V".to_owned(),
        table: QualifiedName { auth: "S".to_owned(), ident: "T".to_owned() },
        columns: vec![0],
        method: "asked".to_owned(),
        unique: false,
        options: Vec::new(),
        collations: Vec::new(),
        nulls: false,
        expressions: Vec::new(),
    };
    let mut batch = Batch::new(1, usize::MAX);
    let slot = batch.slot(&desc, &as_index);
    for row in 0..300 {
        batch.push(Wanted { slot, key: Key(vec![Value::Null]), row, read: (row, hints::NO_LEAF) }).unwrap();
    }
    batch.finish().unwrap();
    let held = index.held().len();
    (held, index.rows.load(Ordering::Relaxed), index.holds.load(Ordering::Relaxed))
}

/// Verifies: [DESIGN] RULES.md D2750. Mending an index whose `holds` does
/// not look up the one entry reads the rows of a key once for the batch,
/// not once for each of the 300 rows that want it, and answers each from
/// them, so every row is held after and none asked of `holds`. An index
/// that looks up one entry is asked `holds` of each row and never its
/// key's rows.
#[test]
fn mending_reads_a_keys_rows_once_a_batch_of_a_method_that_asks_them() {
    assert_eq!(asked(false), (300, 1, 0), "held, rows asked, holds asked");
    assert_eq!(asked(true), (300, 0, 300), "held, rows asked, holds asked");
}

/// The rows inserted after the checkpoint, which recovery redoes and
/// mends. Their entries take several batches of the least work area.
const TOUCHED: u32 = 2000;
/// What an update after the checkpoint adds to the number of each of the
/// first `FEW` rows, past any row's number.
const MOVED: u32 = 1_000_000;
/// The rows checkpointed before, few and many.
const FEW: u32 = 200;
const MANY: u32 = 4000;

/// One method's index over a table T of its own.
struct Kind {
    /// The method, for messages.
    method: &'static str,
    /// The schema S and its tables.
    define: &'static str,
    /// The statements that make the index.
    create: Vec<String>,
    /// The table each row goes to.
    table: &'static str,
    /// The row numbered `n`, as a VALUES row. Of `one`, every row has the
    /// index's same key, else each its own.
    row: fn(u32, bool) -> String,
}

/// A vector of four dimensions, the same of `one`, else row `n`'s own.
fn vector(n: u32, one: bool) -> String {
    let n = if one { 1 } else { n };
    format!("TO_VECTOR('[{n}, 2, 3, 4]', 4, 'FLOAT32')")
}

/// A key of eight characters, the same of `one`, else row `n`'s own.
fn text(n: u32, one: bool) -> String {
    if one { "'same'".to_owned() } else { format!("'k{n}'") }
}

/// The kinds of every built-in method mended.
fn kinds() -> Vec<Kind> {
    keyed().into_iter().chain(documents()).chain(graphs()).chain(vectors()).collect()
}

/// The kinds of the methods of keys, text and geometry.
fn keyed() -> Vec<Kind> {
    vec![
        Kind {
            method: "btree",
            define: "CREATE TABLE T (N INTEGER, V CHAR(8))",
            create: owned(&["CREATE INDEX T_V ON T (V)"]),
            table: "T",
            row: |n, one| format!("({n}, {})", text(n, one)),
        },
        Kind {
            method: "hash",
            define: "CREATE TABLE T (N INTEGER, V CHAR(8))",
            create: owned(&["CREATE INDEX T_V ON T (V) USING hash"]),
            table: "T",
            row: |n, one| format!("({n}, {})", text(n, one)),
        },
        Kind {
            method: "rtree",
            define: "CREATE TABLE T (N INTEGER, G GEOMETRY(4326))",
            create: owned(&["CREATE INDEX T_G ON T (G) USING rtree"]),
            table: "T",
            row: |n, one| format!("({n}, ST_POINT({}, 2, 4326))", if one { 1 } else { n }),
        },
        Kind {
            method: "fulltext",
            define: "CREATE TABLE T (N INTEGER, B VARCHAR(40))",
            create: owned(&["CREATE INDEX T_B ON T (B) USING fulltext"]),
            table: "T",
            row: |n, one| format!("({n}, {})", if one { "'same words'".to_owned() } else { format!("'word{n} other'") }),
        },
    ]
}

/// The kinds of the methods of documents and sparse and hybrid vectors.
fn documents() -> Vec<Kind> {
    vec![
        Kind {
            method: "json",
            define: "CREATE TABLE T (N INTEGER, D VARCHAR(40))",
            create: owned(&["CREATE INDEX T_D ON T (D) USING json"]),
            table: "T",
            row: |n, one| format!("({n}, '{{\"k\":{}}}')", if one { 1 } else { n }),
        },
        Kind {
            method: "xml_value",
            define: "CREATE TABLE T (N INTEGER, X XML(DOCUMENT))",
            create: owned(&["CREATE INDEX T_X ON T (X) USING XML_VALUE"]),
            table: "T",
            row: |n, one| format!("({n}, XMLPARSE(DOCUMENT '<a>{}</a>' STRIP WHITESPACE))", if one { 1 } else { n }),
        },
        Kind {
            method: "inverted",
            define: "CREATE TABLE T (N INTEGER, SV VECTOR(100, 257))",
            create: owned(&["CREATE VECTOR INDEX T_SV ON T (SV) ORGANIZATION INVERTED"]),
            table: "T",
            row: |n, one| {
                format!(
                    "({n}, TO_VECTOR('[100,[7,{}],[1,2]]', 100, 'FLOAT32', 'SPARSE'))",
                    if one { 8 } else { (n % 90).saturating_add(8) }
                )
            },
        },
        Kind {
            method: "hybrid",
            define: "CREATE TABLE T (N INTEGER, B VARCHAR(40), E VECTOR(4))",
            create: owned(&["CREATE HYBRID VECTOR INDEX T_H ON T (B, E)"]),
            table: "T",
            row: |n, one| format!("({n}, {}, {})", if one { "'same words'".to_owned() } else { format!("'word{n}'") }, vector(n, one)),
        },
    ]
}

/// The kinds of the methods of graphs.
fn graphs() -> Vec<Kind> {
    vec![
        Kind {
            method: "adjacency",
            define: "CREATE TABLE E (N INTEGER NOT NULL, SRC INTEGER NOT NULL, DST INTEGER NOT NULL)",
            create: owned(&["CREATE INDEX E_ADJ ON E (SRC, DST) USING adjacency"]),
            table: "E",
            row: |n, one| format!("({n}, 1, {})", if one { 2 } else { n }),
        },
        Kind {
            method: "labels and reachability",
            define: "CREATE TABLE A (ID INTEGER PRIMARY KEY) \
                     CREATE TABLE E (N INTEGER PRIMARY KEY, SRC INTEGER REFERENCES A, DST INTEGER REFERENCES A)",
            create: vec![
                format!("INSERT INTO A VALUES {}", (0_u32..5000).map(|n| format!("({n})")).collect::<Vec<_>>().join(", ")),
                "CREATE PROPERTY GRAPH G VERTEX TABLES (A LABEL A PROPERTIES (ID)) \
                 EDGE TABLES (E SOURCE KEY (SRC) REFERENCES A (ID) DESTINATION KEY (DST) REFERENCES A (ID) LABEL E PROPERTIES (N))"
                    .to_owned(),
                "CREATE LABEL INDEX ON GRAPH G".to_owned(),
                "CREATE REACHABILITY INDEX ON GRAPH G EDGE TABLE E".to_owned(),
            ],
            table: "E",
            row: |n, one| format!("({n}, 1, {})", if one { 2 } else { n % 5000 }),
        },
    ]
}

/// The kinds of the vector engines.
fn vectors() -> Vec<Kind> {
    ["diskann", "hnsw", "ivf"]
        .into_iter()
        .map(|method| Kind {
            method,
            define: "CREATE TABLE T (N INTEGER, V VECTOR(4, FLOAT32))",
            create: vec![format!("CREATE INDEX T_V ON T (V) USING {method}")],
            table: "T",
            row: |n, one| format!("({n}, {})", vector(n, one)),
        })
        .collect()
}

/// `statements` owned.
fn owned(statements: &[&str]) -> Vec<String> {
    statements.iter().map(|s| (*s).to_owned()).collect()
}

/// `n` as a setting's value.
fn number(n: i64) -> Value {
    Value::Exact(Decimal::new(i128::from(n), 0))
}

/// The index entries mending compares as a database opens after a crash,
/// of `kind`'s index over `rows` rows checkpointed, then `TOUCHED` more
/// inserted after the checkpoint, every row of one key if `one`. It runs
/// on this thread alone, in batches of the least work area, as the count
/// kept is this thread's.
fn mended_visits(kind: &Kind, rows: u32, one: bool) -> u64 {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let dir = std::path::Path::new("/linear");
    let open = || {
        let db = Database::new();
        db.set_job_policy(JobPolicy::Manual).unwrap();
        db.set_setting("EXECUTOR.WORKERS", &number(1)).unwrap();
        db.set_setting("MEMORY.WORK_BYTES", &number(64 << 10)).unwrap();
        let opened = db.open_files(&fs, dir, &OpenOptions::default()).unwrap();
        db.set_setting("CHECKPOINT.AFTER_CHANGES", &number(i64::MAX)).unwrap();
        db.set_setting("CHECKPOINT.AFTER_BYTES", &number(i64::MAX)).unwrap();
        db.set_setting("CHECKPOINT.AFTER_MS", &number(0)).unwrap();
        (db, opened)
    };
    let (crashed, _) = open();
    crashed.schema(&format!("CREATE SCHEMA AUTHORIZATION S {}", kind.define)).unwrap();
    let s = crashed.session("S");
    for sql in &kind.create {
        s.run(sql).unwrap_or_else(|e| panic!("{}: {sql}: {e}", kind.method));
        s.commit().unwrap();
    }
    let insert = |from: u32, to: u32| {
        for start in (from..to).step_by(250) {
            let values: Vec<String> = (start..to.min(start.saturating_add(250))).map(|n| (kind.row)(n, one)).collect();
            s.run(&format!("INSERT INTO {} VALUES {}", kind.table, values.join(", "))).unwrap_or_else(|e| panic!("{}: {e}", kind.method));
        }
        s.commit().unwrap();
    };
    insert(0, rows);
    crashed.checkpoint().unwrap();
    insert(rows, rows.saturating_add(TOUCHED));
    // Rows the checkpoint holds are changed too, so the entries mending
    // looks up are found as well as missed.
    s.run(&format!("UPDATE {} SET N = N + {MOVED} WHERE N < {FEW}", kind.table)).unwrap_or_else(|e| panic!("{}: {e}", kind.method));
    s.commit().unwrap();
    drop((s, crashed));
    crate::index::VISITED.with(|v| v.set(0));
    let (_db, opened) = open();
    let visits = crate::index::VISITED.with(std::cell::Cell::get);
    assert!(matches!(opened, Opened::Recovered(report) if report.redone >= u64::from(TOUCHED)), "{}: {opened:?}", kind.method);
    visits
}

/// Verifies: [DESIGN] RULES.md D2750, D1497. Mending each built-in
/// method's index after a crash compares as many entries over 4000 rows
/// checkpointed as over 200, with 2000 rows inserted over them in many
/// batches and the first 200 updated, whether every row has one key or each its own. So a reopen's
/// mending is linear in the rows it touched, whatever the key's spread or
/// the index's size. Regression test (R-TEST-7). An IVF index read the
/// whole list of the vector for each row, and the vector, sparse, hash and
/// R-tree methods every entry of the key, so a replica of large vector
/// indexes took minutes to listen.
#[test]
fn mending_each_method_compares_as_much_however_large_the_index() {
    let mut grew = Vec::new();
    for kind in kinds() {
        for one in [true, false] {
            let (few, many) = (mended_visits(&kind, FEW, one), mended_visits(&kind, MANY, one));
            if many > few.saturating_mul(2).saturating_add(u64::from(TOUCHED)) {
                grew.push(format!("{} (one key {one}): {few} entries over {FEW} rows, {many} over {MANY}", kind.method));
            }
        }
    }
    assert!(grew.is_empty(), "{grew:#?}");
}
