//! \[DESIGN\] (RULES.md D297, D1572, D1573) Queries read through a hash
//! index and an R-tree, of numeric points and of geometries, cut into
//! morsels and run on four threads, give the rows they give read whole on
//! one, and EXPLAIN names the order each index is cut in.

use turborel::db::{Database, Session};
use turborel::params::Params;
use turborel::threads::JobPolicy;
use turborel::value::{Decimal, Value};

use crate::common::{exec, rows};

/// Rows of each table.
const ROWS: i64 = 6_000;

/// Tables H, of K, G one of 50 and V, with a hash index on G; P, of K and
/// a point (X, Y) under 1,000 each, with an R-tree on them; and S, of K
/// and a geometry of SRID 0, a point or every third a line, and an empty
/// point at K 0, with an R-tree on it.
fn tables() -> (Database, Session) {
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.set_setting("EXECUTOR.WORKERS", &Value::Exact(Decimal::new(4, 0))).unwrap();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION A \
         CREATE TABLE H (K INTEGER NOT NULL PRIMARY KEY, G INTEGER, V INTEGER) \
         CREATE TABLE P (K INTEGER NOT NULL PRIMARY KEY, X DOUBLE PRECISION, Y DOUBLE PRECISION) \
         CREATE TABLE S (K INTEGER NOT NULL PRIMARY KEY, SHAPE GEOMETRY(0))",
    )
    .unwrap();
    let owner = db.session("A");
    for first in (0..ROWS).step_by(500) {
        let ks = first..first + 500;
        let hashed: Vec<String> = ks.clone().map(|k| format!("({k}, {}, {})", k % 50, k * 13 % 101)).collect();
        let points: Vec<String> = ks.clone().map(|k| format!("({k}, {}, {})", k * 37 % 997, k * 91 % 991)).collect();
        let shapes: Vec<String> = ks
            .map(|k| {
                let (east, north) = (k * 37 % 997, k * 91 % 991);
                let text = if k == 0 {
                    "POINT EMPTY".to_owned()
                } else if k % 3 == 0 {
                    format!("LINESTRING ({east} {north}, {} {})", east + 4, north + 1)
                } else {
                    format!("POINT ({east} {north})")
                };
                format!("({k}, ST_GEOMFROMTEXT('{text}', 0))")
            })
            .collect();
        for (table, values) in [("H", hashed), ("P", points), ("S", shapes)] {
            owner.run(&format!("INSERT INTO {table} VALUES {}", values.join(", "))).unwrap();
        }
    }
    // An index statement runs outside a transaction.
    owner.commit().unwrap();
    for index in
        ["CREATE INDEX HG ON H (G) USING hash", "CREATE INDEX PXY ON P (X, Y) USING rtree", "CREATE INDEX SS ON S (SHAPE) USING rtree"]
    {
        owner.run(index).unwrap();
        owner.commit().unwrap();
    }
    db.maintain().unwrap();
    (db, owner)
}

/// The rows of `sql` read whole on one thread, then in morsels of 32
/// rows on four, sorted, and its plan then.
fn both(s: &Session, sql: &str) -> (Vec<String>, Vec<String>, String) {
    exec(s, "SET EXECUTOR.DEGREE = 1").unwrap();
    let mut alone = rows(s, sql).unwrap();
    for set in ["SET EXECUTOR.DEGREE = 4", "SET EXECUTOR.MORSEL_ROWS = 32", "SET EXECUTOR.PARALLEL_MIN_ROWS = 0"] {
        exec(s, set).unwrap();
    }
    let shown = s.physical_plan(sql, &Params::new()).unwrap_or_else(|e| panic!("{sql}: {e}"));
    let mut together = rows(s, sql).unwrap();
    alone.sort();
    together.sort();
    (alone, together, shown)
}

/// Verifies: [DESIGN] RULES.md D297, D1572, D1573. An equality through a
/// hash index, a window of comparisons and an intersection, a relation
/// and a distance through an R-tree, each filtered further, give in
/// morsels on four threads the rows read whole on one, and EXPLAIN shows
/// each part cut by the hashes or the centres of its index.
#[test]
fn hash_and_rtree_reads_in_morsels_give_the_rows_read_whole() {
    let (_db, a) = tables();
    let cases = [
        ("SELECT K, V FROM H WHERE G = 3 AND V < 50", "cut by hashes of HG"),
        ("SELECT G, COUNT(*), SUM(V) FROM H WHERE G = 5 AND V > 20 GROUP BY G", "cut by hashes of HG"),
        ("SELECT K, X FROM P WHERE X BETWEEN 100 AND 300 AND Y < 300 AND Y <> X", "cut by centres of PXY"),
        (
            "SELECT K FROM S WHERE ST_INTERSECTS(SHAPE, ST_GEOMFROMTEXT('POLYGON ((100 100, 300 100, 300 300, 100 300, 100 100))', 0)) = 1 \
             AND K <> 7",
            "cut by centres of SS",
        ),
        ("SELECT K FROM S WHERE ST_DISTANCE(SHAPE, ST_GEOMFROMTEXT('POINT (500 500)', 0)) <= 100 AND K <> 7", "cut by centres of SS"),
    ];
    for (sql, cut) in cases {
        let (alone, together, shown) = both(&a, sql);
        assert!(!alone.is_empty(), "{sql} finds rows");
        assert_eq!(together, alone, "{sql}\n{shown}");
        assert!(shown.contains(cut) && shown.contains("Parallel  (degree=4"), "{sql}\n{shown}");
    }
}
