//! The measurement behind `BLOOM_ROW` and `PHASE_ROWS` (RULES.md D667). A
//! chain of two joins, A to B by K and B to C by J, a filter on C keeping
//! 1%, 10% or 50% of its rows, runs over tables of four sizes, from a
//! chain of few rows to one of many. Run with each pair of the values
//! swept, the pair whose plans run the cases fastest together is the
//! measured best, as both decide only whether a phase is planned.

use super::fetched;
use super::harness::{Bench, Case};
use turborel::db::Database;

/// Rows of A, B and C, of each size.
const SIZES: [(u64, u64, u64); 4] = [(200, 100, 50), (10_000, 2_000, 500), (200_000, 20_000, 2_000), (1_000_000, 200_000, 20_000)];
/// The shares of C's rows its filter keeps, in percent.
const KEPT: [u64; 3] = [1, 10, 50];
/// Rows inserted by one statement as a table is filled.
const BATCH: u64 = 1_000;

/// Measures each size's chain under each filter.
pub fn sweep(bench: &Bench) {
    for (a, b, c) in SIZES {
        let db = database((a, b, c));
        let s = db.session("P");
        for kept in KEPT {
            let sql = format!("SELECT COUNT(*) FROM A, B, C WHERE A.K = B.K AND B.J = C.J AND C.F < {kept}");
            bench.measure(Case::new(format!("chain of {a}, {b} and {c} rows, {kept}% of C kept"), "rows"), || {
                fetched(&s, &sql);
                a + b + c
            });
        }
    }
}

/// Schema P with A of `a` rows, each of B's keys alike often, B of `b`
/// rows, each of C's keys alike often, and C of `c` rows, F a percentile
/// spread over them. Their statistics are gathered.
fn database((a, b, c): (u64, u64, u64)) -> Database {
    let db = Database::new();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION P
           CREATE TABLE A (K INTEGER NOT NULL, X INTEGER)
           CREATE TABLE B (K INTEGER NOT NULL, J INTEGER NOT NULL)
           CREATE TABLE C (J INTEGER NOT NULL, F INTEGER NOT NULL)",
    )
    .unwrap();
    let s = db.session("P");
    let fill = |table: &str, rows: u64, row: &dyn Fn(u64) -> String| {
        for first in (0..rows).step_by(BATCH as usize) {
            let values: Vec<String> = (first..(first + BATCH).min(rows)).map(row).collect();
            s.run(&format!("INSERT INTO {table} VALUES {}", values.join(", "))).unwrap();
        }
    };
    fill("A", a, &|n| format!("({}, {n})", (n * 7_919) % b));
    fill("B", b, &|n| format!("({n}, {})", (n * 7_919) % c));
    fill("C", c, &|n| format!("({n}, {})", (n * 7_919) % 100));
    s.commit().unwrap();
    for table in ["P.A", "P.B", "P.C"] {
        db.analyze(table).unwrap();
    }
    db
}
