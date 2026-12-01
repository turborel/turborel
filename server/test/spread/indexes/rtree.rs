//! The R-tree's parts spread, cut in stripes by the x of its entries'
//! centres (RULES.md D1508, D1573), as every method's are compared
//! (`indexes.rs`).

use super::{Case, compared};

/// The rows of each table, so a window of a few hundredths of them reads
/// more morsels than the threads here and on two members take.
const ROWS: usize = 20_000;

/// The INSERTs of `ROWS` rows into `table`, 500 a statement, each its key
/// and what `of` gives of it.
fn inserts(table: &str, of: impl Fn(usize) -> String) -> Vec<String> {
    (0..ROWS)
        .step_by(500)
        .map(|first| {
            let values: Vec<String> = (first..first + 500).map(|k| format!("({k}, {})", of(k))).collect();
            format!("INSERT INTO {table} VALUES {}", values.join(", "))
        })
        .collect()
}

/// Verifies: [EXTENSION] RULES.md D1508, D1573. A window of comparisons
/// of an R-tree of points, filtered further, gives the same rows read on
/// one node and spread over two members, on the primary and on a backup,
/// and EXPLAIN shows the index cut by its centres.
#[test]
fn an_rtree_of_points_spreads_cut_by_its_centres() {
    let filled = inserts("P", |k| format!("{}, {}", (k * 37) % 997, (k * 91) % 991))
        .into_iter()
        .chain(["CREATE INDEX PXY ON P (X, Y) USING rtree".to_owned()])
        .collect();
    compared(&Case {
        name: "spread-rtree",
        tables: "CREATE SCHEMA AUTHORIZATION Y CREATE TABLE P (K INTEGER NOT NULL PRIMARY KEY, X DOUBLE PRECISION, Y DOUBLE PRECISION)",
        filled,
        counted: "SELECT COUNT(*), SUM(X) FROM P",
        queries: &[
            "SELECT K, X FROM P WHERE X BETWEEN 100 AND 300 AND Y < 300 AND MOD(K, 4) <> 3",
            "SELECT COUNT(*), SUM(Y) FROM P WHERE X > 700 AND Y BETWEEN 100 AND 300 AND MOD(K, 4) <> 3",
        ],
        cut: "cut by centres of PXY",
    });
}

/// Verifies: [EXTENSION] RULES.md D1508, D1573. An intersection and a
/// distance of an R-tree of geometries, filtered further, give the same
/// rows read on one node and spread over two members, and EXPLAIN shows
/// the index cut by its centres.
#[test]
fn an_rtree_of_geometries_spreads_cut_by_its_centres() {
    let filled = inserts("S", |k| {
        let (x, y) = ((k * 37) % 997, (k * 91) % 991);
        let text = if k % 3 == 0 { format!("LINESTRING ({x} {y}, {} {})", x + 4, y + 1) } else { format!("POINT ({x} {y})") };
        format!("ST_GEOMFROMTEXT('{text}', 0)")
    })
    .into_iter()
    .chain(["CREATE INDEX SS ON S (SHAPE) USING rtree".to_owned()])
    .collect();
    compared(&Case {
        name: "spread-rtree-geometry",
        tables: "CREATE SCHEMA AUTHORIZATION Y CREATE TABLE S (K INTEGER NOT NULL PRIMARY KEY, SHAPE GEOMETRY(0))",
        filled,
        counted: "SELECT COUNT(*) FROM S",
        queries: &[
            "SELECT K FROM S WHERE ST_INTERSECTS(SHAPE, ST_GEOMFROMTEXT('POLYGON ((100 100, 250 100, 250 250, 100 250, 100 100))', 0)) = 1 \
             AND MOD(K, 4) <> 3",
            "SELECT COUNT(*) FROM S WHERE ST_DISTANCE(SHAPE, ST_GEOMFROMTEXT('POINT (500 500)', 0)) <= 80 AND MOD(K, 4) <> 3",
        ],
        cut: "cut by centres of SS",
    });
}
