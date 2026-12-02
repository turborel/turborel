//! Unit tests of the work recovery's mending does for each built-in index
//! method (RULES.md D2750, R-TEST-7). The entries a mending compares are
//! counted (`index/visited.rs`), and held not to grow with the rows that
//! share a key, nor with the entries an index holds.

use std::sync::Arc;

use crate::db::{Database, OpenOptions, Opened};
use crate::disk::io::FileSystem;
use crate::disk::memory::MemoryFileSystem;
use crate::threads::JobPolicy;
use crate::value::{Decimal, Value};

/// The rows inserted after the checkpoint, which recovery redoes and
/// mends. Their entries take several batches of the least work area.
const TOUCHED: u32 = 2000;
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
    let mut kinds = vec![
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
            row: |n, one| format!("({n}, TO_VECTOR('[100,[7,{}],[1,2]]', 100, 'FLOAT32', 'SPARSE'))", if one { 8 } else { 8 + n % 90 }),
        },
        Kind {
            method: "hybrid",
            define: "CREATE TABLE T (N INTEGER, B VARCHAR(40), E VECTOR(4))",
            create: owned(&["CREATE HYBRID VECTOR INDEX T_H ON T (B, E)"]),
            table: "T",
            row: |n, one| format!("({n}, {}, {})", if one { "'same words'".to_owned() } else { format!("'word{n}'") }, vector(n, one)),
        },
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
                format!("INSERT INTO A VALUES {}", (0..5000).map(|n| format!("({n})")).collect::<Vec<_>>().join(", ")),
                "CREATE PROPERTY GRAPH G VERTEX TABLES (A LABEL A PROPERTIES (ID)) \
                 EDGE TABLES (E SOURCE KEY (SRC) REFERENCES A (ID) DESTINATION KEY (DST) REFERENCES A (ID) LABEL E PROPERTIES (N))"
                    .to_owned(),
                "CREATE LABEL INDEX ON GRAPH G".to_owned(),
                "CREATE REACHABILITY INDEX ON GRAPH G EDGE TABLE E".to_owned(),
            ],
            table: "E",
            row: |n, one| format!("({n}, 1, {})", if one { 2 } else { n % 5000 }),
        },
    ];
    for method in ["diskann", "hnsw", "ivf"] {
        kinds.push(Kind {
            method,
            define: "CREATE TABLE T (N INTEGER, V VECTOR(4, FLOAT32))",
            create: vec![format!("CREATE INDEX T_V ON T (V) USING {method}")],
            table: "T",
            row: |n, one| format!("({n}, {})", vector(n, one)),
        });
    }
    kinds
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
            let values: Vec<String> = (start..to.min(start + 250)).map(|n| (kind.row)(n, one)).collect();
            s.run(&format!("INSERT INTO {} VALUES {}", kind.table, values.join(", "))).unwrap_or_else(|e| panic!("{}: {e}", kind.method));
        }
        s.commit().unwrap();
    };
    insert(0, rows);
    crashed.checkpoint().unwrap();
    insert(rows, rows + TOUCHED);
    drop((s, crashed));
    crate::index::VISITED.with(|v| v.set(0));
    let (_db, opened) = open();
    let visits = crate::index::VISITED.with(std::cell::Cell::get);
    assert!(matches!(opened, Opened::Recovered(report) if report.redone >= u64::from(TOUCHED)), "{}: {opened:?}", kind.method);
    visits
}

/// Verifies: [DESIGN] RULES.md D2750, D1497. Mending each built-in
/// method's index after a crash compares as many entries over 4000 rows
/// checkpointed as over 200, with 2000 rows redone over them in many
/// batches, whether every row has one key or each its own. So a reopen's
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
