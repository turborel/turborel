//! What reading vectors costs, kept in a row's fixed part and out of line
//! (RULES.md D1608). Two tables of 20,000 rows hold vectors of FLOAT32, one
//! of 64 dimensions, in place, and one of 768, each value out of line. A
//! scan reads every vector for its distance from a query; an exact nearest
//! search sorts the rows by it; and an HNSW index of SQ8 codes finds the
//! nearest by its codes and re-ranks its candidates by the vectors read
//! from the table. TURBOREL_VECTORS names one table, IN_PLACE or OUT_OF_LINE,
//! to run it alone. Run with `cargo xtask bench`, on the harness (RULES.md
//! R-BENCH-1).

#![allow(
    clippy::unwrap_used,
    clippy::as_conversions,
    clippy::arithmetic_side_effects,
    clippy::integer_division,
    clippy::indexing_slicing,
    clippy::cast_possible_truncation,
    missing_docs,
    reason = "benchmark code: a failure ends the run (RULES.md R-DEV-3)"
)]

mod harness;

use harness::{Bench, Case};
use turborel::db::{Database, Session};
use turborel::hash::xxhash::xxh3_64_words;
use turborel::value::{Decimal, Value};

/// Rows of each table.
const ROWS: u64 = 20_000;
/// Rows of one INSERT, and of one transaction of the setup.
const PER_INSERT: u64 = 100;
/// Nearest searches of one run.
const SEARCHES: u64 = 20;
/// Each table, its dimensions and how its vectors are kept.
const TABLES: [(&str, u32, &str); 2] = [("IN_PLACE", 64, "in place"), ("OUT_OF_LINE", 768, "out of line")];
/// The variable naming the one table to run.
const ONLY: &str = "TURBOREL_VECTORS";

fn main() {
    let bench = Bench::new("vectors_kept");
    let only = std::env::var(ONLY).ok();
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION V").unwrap();
    let s = db.session("V");
    for (table, dims, how) in TABLES {
        if only.as_deref().is_some_and(|name| name != table) {
            continue;
        }
        filled(&s, table, dims);
        let scan = format!("SELECT COUNT(*) FROM {table} WHERE L2_DISTANCE(V, {}) >= 0", literal(dims, ROWS));
        bench.measure(Case::new(format!("scan, {dims} dims {how}"), "rows read"), || {
            assert_eq!(format!("{:?}", one(&s, &scan)), format!("{:?}", Some(Value::Exact(Decimal::new(i128::from(ROWS), 0)))));
            ROWS
        });
        let exact =
            |n: u64| format!("SELECT K FROM {table} ORDER BY L2_DISTANCE(V, {}) FETCH EXACT FIRST 10 ROWS ONLY", literal(dims, ROWS + n));
        bench.measure(Case::new(format!("exact nearest, {dims} dims {how}"), "rows read"), || {
            (0..2).for_each(|n| drop(one(&s, &exact(n))));
            2 * ROWS
        });
        s.run(&format!(
            "CREATE INDEX {table}_V ON {table} (V) USING hnsw WITH (HNSW.METRIC = EUCLIDEAN, HNSW.QUANTIZER = SQ8, \
             HNSW.RERANK = ON, HNSW.EF_SEARCH = 100)"
        ))
        .unwrap();
        s.commit().unwrap();
        let approx =
            |n: u64| format!("SELECT K FROM {table} ORDER BY L2_DISTANCE(V, {}) FETCH APPROX FIRST 10 ROWS ONLY", literal(dims, ROWS + n));
        bench.measure(Case::new(format!("re-ranked nearest, {dims} dims {how}"), "searches"), || {
            (0..SEARCHES).for_each(|n| drop(one(&s, &approx(n))));
            SEARCHES
        });
    }
}

/// Fills `table` (K INTEGER, V VECTOR(`dims`, FLOAT32)) with `ROWS` rows,
/// row k of vector k.
fn filled(s: &Session, table: &str, dims: u32) {
    s.run(&format!("CREATE TABLE {table} (K INTEGER, V VECTOR({dims}, FLOAT32))")).unwrap();
    for start in (0..ROWS).step_by(PER_INSERT as usize) {
        let rows: Vec<String> = (start..start + PER_INSERT).map(|k| format!("({k}, '{}')", text(dims, k))).collect();
        s.run(&format!("INSERT INTO {table} VALUES {}", rows.join(", "))).unwrap();
        s.commit().unwrap();
    }
}

/// Vector `seed` of `dims` whole numbers from -1000 to 1000, as text.
fn text(dims: u32, seed: u64) -> String {
    let shown: Vec<String> = (0..u64::from(dims)).map(|d| ((xxh3_64_words(&[seed, d], 0) % 2001) as i64 - 1000).to_string()).collect();
    format!("[{}]", shown.join(","))
}

/// Vector `seed` as a literal of VECTOR(`dims`, FLOAT32).
fn literal(dims: u32, seed: u64) -> String {
    format!("TO_VECTOR('{}', {dims}, 'FLOAT32')", text(dims, seed))
}

/// The first column of the first row of `sql`, every row fetched.
fn one(s: &Session, sql: &str) -> Option<Value> {
    let mut cursor = s.open_cursor(sql).unwrap();
    let first = cursor.fetch().unwrap().map(|row| row[0].clone());
    while cursor.fetch().unwrap().is_some() {}
    drop(cursor);
    s.commit().unwrap();
    first
}
