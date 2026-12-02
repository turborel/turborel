//! Rows a LEFT join pads with nulls in a spread part, read above by a mark
//! join of a NOT IN correlated by the padded columns, and a part whose
//! members keep no row (RULES.md D15, D1075, D1510, D1514). A morsel a
//! member gives is gathered into batches of the pipeline's columns, and
//! one of no row gives no batch, so no batch lacks a column its layout
//! says, by batches or row by row.

use turborel_test_support::database::rows;

use super::group::Group;
use super::{analyzed, caught_up, now, reader, spread};
use crate::replication::eventually;

/// The queries, each over A LEFT JOIN C, its right empty as no N passes 9,
/// read above by a mark join. The left, a table expression, keeps the rows
/// of one N, so a part gives back far fewer rows than it reads and spreads. The last keeps no
/// row of the left, so each member's morsels give none.
const QUERIES: [&str; 3] = [
    "SELECT X.K, Y.N FROM (SELECT * FROM A WHERE N = 3) X LEFT JOIN C Y ON X.G = Y.G AND Y.N > 9 WHERE X.S LIKE '%B%' OR NOT (X.K IN (SELECT S.V FROM C S WHERE S.V = Y.N))",
    "SELECT Y.G FROM (SELECT * FROM A WHERE N = 3) X LEFT JOIN C Y ON X.G = Y.G AND Y.N > 9 WHERE (Y.V NOT BETWEEN 13 AND 2 AND X.S LIKE '%B%') OR NOT (X.K IN (SELECT S.V FROM C S WHERE S.V = Y.N AND S.G < 4))",
    "SELECT X.K, Y.N FROM (SELECT * FROM A WHERE N > 9) X LEFT JOIN C Y ON X.G = Y.G AND Y.N > 9 WHERE X.S LIKE '%B%' OR NOT (X.K IN (SELECT S.V FROM C S WHERE S.V = Y.N))",
];

/// The rows of A, many morsels of them.
const ROWS: i64 = 3_000;

/// Row `k` of a table whose values move by `step`, each column null at a
/// period of its own.
fn row(k: i64, step: i64) -> String {
    let or_null = |period: i64, value: String| if k % period == 0 { "NULL".to_owned() } else { value };
    let strings = ["A", "AB", "BA", "B", "ABC", "BAB"];
    let text = strings.get(usize::try_from(k * step % 6).unwrap()).unwrap();
    let group = or_null(7, (k * step % 5).to_string());
    let number = or_null(11, (k * 13 * step % 17 - 8).to_string());
    let value = or_null(13, format!("{}.5", k * step % 9 - 3));
    format!("({k}, {group}, {number}, {}, {value})", or_null(9, format!("'{text}'")))
}

/// The rows of `sql` in `s`, sorted.
fn sorted(s: &turborel::db::Session, sql: &str) -> Vec<String> {
    let mut found = rows(s, sql).unwrap();
    found.sort();
    found
}

/// Verifies: [ISO/IEC 9075:1992 §7.5 GR5b, §8.4] [EXTENSION] RULES.md D15,
/// D1075, D1510, D1514. Spread over two members, by batches and row by
/// row, its links costing nothing, a LEFT join of the rows of 3,000 that
/// hold one N, whose right operand gives no row, read above by a mark
/// join of a NOT IN correlated by its padded columns, gives the rows it
/// gives read alone, and so does one whose left keeps no row, each
/// member's morsels giving none. EXPLAIN ANALYZE shows members gave
/// morsels of each. A batch of no row that lacked a column of its layout
/// would move the mark into another column's place and lose every row.
#[test]
fn rows_padded_in_a_spread_part_are_read_as_alone() {
    let group = Group::new("spread-padded", 3);
    group.on_primary(|db| {
        if db.owner().map_err(|e| e.code)?.is_none() {
            Group::user(db, "OWNER")?;
            db.set_owner("OWNER").map_err(|e| e.code)?;
        }
        Group::begun(db)?;
        db.schema(
            "CREATE SCHEMA AUTHORIZATION Y \
             CREATE TABLE A (K INTEGER NOT NULL PRIMARY KEY, G INTEGER, N INTEGER, S CHAR(4), V DECIMAL(5,1)) \
             CREATE TABLE C (K INTEGER NOT NULL, G INTEGER, N INTEGER, S CHAR(4), V DECIMAL(5,1))",
        )
        .map_err(|e| e.code)?;
        let s = db.session("Y");
        for first in (1..=ROWS).step_by(500) {
            let values: Vec<String> = (first..first + 500).map(|k| row(k, 1)).collect();
            s.run(&format!("INSERT INTO A VALUES {}", values.join(", "))).map_err(|e| e.code)?;
        }
        let values: Vec<String> = (1..=8).map(|k| row(k, 3)).collect();
        s.run(&format!("INSERT INTO C VALUES {}", values.join(", "))).map_err(|e| e.code)?;
        s.commit().map_err(|e| e.code)
    });
    for node in &group.nodes {
        for (sql, want) in [("SELECT COUNT(*) FROM C", "8".to_owned()), ("SELECT COUNT(*) FROM A", ROWS.to_string())] {
            assert!(caught_up(&node.db, sql, &want), "{sql}: {:?}\n{:?}", now(&node.db, sql), node.kept.all());
        }
    }
    let db = &group.nodes[group.primary()].db;
    let (alone, spread_out) = (reader(db, "Y", 0), reader(db, "Y", 2));
    for batches in ["ON", "OFF"] {
        for s in [&alone, &spread_out] {
            s.run(&format!("SET EXECUTOR.BATCHES = '{batches}'")).unwrap();
        }
        for sql in QUERIES {
            assert!(eventually(|| spread(&spread_out, sql)), "batches {batches} spreads {sql}:\n{}", analyzed(&spread_out, sql));
            assert_eq!(sorted(&spread_out, sql), sorted(&alone, sql), "batches {batches}: {sql}");
        }
    }
    drop((alone, spread_out));
    group.stop_all();
}
