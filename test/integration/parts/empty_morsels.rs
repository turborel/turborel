//! \[DESIGN\] Reads through an index of each method cut into parts, some
//! parts and morsels finding no row, under a LEFT join, give the rows the
//! read gives alone, read by batch and by row (RULES.md D1570, D389). A
//! built operand that gave no row once had a batch of no column, which
//! broke a LEFT join's rows of nulls, so each method's cuts are shown
//! here to make empty morsels that every consumer reads as the serial
//! read does.

use turborel::db::{Database, Session};

use crate::common::{exec, rows};

/// The rows of T. The first `HOT` of them are the only ones each probe
/// finds, so the parts cut past them find none.
const ROWS: u32 = 6_000;
/// The rows each probe finds, the first of T.
const HOT: u32 = 120;

/// Row `k` of T (K, G, N, X, Y, T, J, SRC, DST, XD). A hot row has small
/// values, the word "hot", a document of kind "hot", a source below 5 and
/// an order of heat "hot". A cold row has none of them.
fn row(k: u32) -> String {
    let hot = k < HOT;
    let (group, number) = if hot { (k % 5, k % 7) } else { (100 + k % 5, 100 + k % 7) };
    let (across, up) = if hot { (k % 6, (k * 7) % 6) } else { (500 + k % 40, 500 + k % 30) };
    let heat = if hot { "hot" } else { "cold" };
    let source = if hot { k % 5 } else { 100 + k % 5 };
    format!(
        "({k}, {group}, {number}, {across}, {up}, '{heat} word{} text', '{{\"kind\":\"{heat}\",\"n\":{}}}', {source}, {}, \
         XMLPARSE(DOCUMENT '<order heat=\"{heat}\"><item>i{}</item></order>' STRIP WHITESPACE))",
        k % 11,
        k % 13,
        k % 17,
        k % 4
    )
}

/// Schema A of T, its indexes but an XML one, and L of 200 keys, some
/// matching hot rows of T and some none.
fn tables() -> (Database, Session) {
    let db = Database::new();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION A \
         CREATE TABLE T (K INTEGER NOT NULL, G INTEGER, N INTEGER, X DOUBLE PRECISION, Y DOUBLE PRECISION, \
         T VARCHAR(100), J VARCHAR(200), SRC INTEGER NOT NULL, DST INTEGER NOT NULL, XD XML(DOCUMENT)) \
         CREATE TABLE L (K INTEGER, V INTEGER)",
    )
    .unwrap();
    let s = db.session("A");
    exec(&s, "SET SQL.FUNCTION_CALLS = 'ON'").unwrap();
    for first in (0..ROWS).step_by(300) {
        let values: Vec<String> = (first..first + 300).map(row).collect();
        exec(&s, &format!("INSERT INTO T VALUES {}", values.join(", "))).unwrap();
    }
    let keys: Vec<String> = (0..200_u32).map(|k| format!("({}, {k})", k * 3)).collect();
    exec(&s, &format!("INSERT INTO L VALUES {}", keys.join(", "))).unwrap();
    exec(&s, "COMMIT WORK").unwrap();
    for index in [
        "CREATE INDEX T_G ON T (G)",
        "CREATE INDEX T_N ON T (N) USING hash",
        "CREATE INDEX T_XY ON T (X, Y) USING rtree",
        "CREATE INDEX T_T ON T (T) USING fulltext",
        "CREATE INDEX T_J ON T (J) USING json",
        "CREATE INDEX T_SD ON T (SRC, DST) USING adjacency",
    ] {
        exec(&s, index).unwrap();
    }
    exec(&s, "COMMIT WORK").unwrap();
    (db, s)
}

/// The settings of a read alone.
const ALONE: [&str; 2] = ["SET EXECUTOR.DEGREE = 1", "SET EXECUTOR.PARALLEL_MIN_ROWS = 65536"];
/// The settings of a read in parts of few rows on four threads.
const PARTS: [&str; 3] = ["SET EXECUTOR.DEGREE = 4", "SET EXECUTOR.MORSEL_ROWS = 16", "SET EXECUTOR.PARALLEL_MIN_ROWS = 0"];

/// Asserts that each query of `probe`, a condition read through index
/// `index`, a LEFT join of T's rows it finds to L and of L to them, gives
/// in parts, by batch and by row, the rows it gives alone, and answers
/// EXPLAIN in parts of each.
fn alike(s: &Session, probe: &str) -> String {
    let queries = [
        format!("SELECT T.K, L.V FROM T LEFT JOIN L ON T.K = L.K WHERE {probe} AND MOD(T.K, 50) = 0 ORDER BY T.K, L.V"),
        format!("SELECT L.K, R.K, R.G FROM L LEFT JOIN (SELECT K, G FROM T WHERE {probe} AND MOD(K, 50) = 0) R ON L.K = R.K ORDER BY L.K"),
    ];
    let mut plans = String::new();
    for sql in &queries {
        for set in ALONE.iter().chain(["SET EXECUTOR.BATCHES = 'OFF'"].iter()) {
            exec(s, set).unwrap();
        }
        let alone = rows(s, sql);
        assert!(alone.as_ref().is_ok_and(|r| !r.is_empty()), "{sql}: {alone:?}");
        for set in PARTS {
            exec(s, set).unwrap();
        }
        let shown = s.physical_plan(sql, &turborel::params::Params::new()).unwrap();
        plans.push_str(&shown);
        for batches in ["ON", "OFF"] {
            exec(s, &format!("SET EXECUTOR.BATCHES = '{batches}'")).unwrap();
            assert_eq!(rows(s, sql), alone, "{sql}, batches {batches}: {shown}");
        }
    }
    plans
}

/// Verifies: [DESIGN] RULES.md D1570, D389. A probe of a B-link, a hash,
/// an R-tree, a full-text, a json and an adjacency index finding rows in
/// the first cuts alone, filtered past the index so most morsels keep no
/// row, read as a LEFT join's preserved side and as its other side, gives
/// in parts, by batch and by row, the rows it gives alone, and each is
/// read in parts cut by its index.
#[test]
fn empty_morsels_of_each_method_under_a_left_join_read_as_alone() {
    let (_db, s) = tables();
    for (index, probe) in [
        ("T_G", "G BETWEEN 0 AND 4"),
        ("T_N", "N = 3"),
        ("T_XY", "X BETWEEN 0 AND 5 AND Y BETWEEN 0 AND 5"),
        ("T_T", "TEXT_MATCHES(T, 'hot')"),
        ("T_J", "JSON_VALUE(J, 'lax $.kind') = 'hot'"),
        ("T_SD", "SRC = 3"),
    ] {
        let plans = alike(&s, probe);
        assert!(plans.contains(&format!(" of {index}")), "{index}: read in parts: {plans}");
    }
}

/// Verifies: [EXTENSION] RULES.md D1575, D389. A query through each XML
/// index method finding rows in the first cuts alone, filtered past the
/// index, read as a LEFT join's preserved side and as its other side,
/// gives in parts, by batch and by row, the rows it gives alone. Of
/// `xml_path` and `xml_property` it is read in parts cut by rows.
#[test]
fn empty_morsels_of_each_xml_method_under_a_left_join_read_as_alone() {
    let (_db, s) = tables();
    for method in ["XML_PATH", "XML_VALUE", "XML_PROPERTY", "XML_PRIMARY"] {
        exec(&s, &format!("CREATE INDEX T_XD ON T (XD) USING {method}")).unwrap();
        exec(&s, "COMMIT WORK").unwrap();
        let plans = alike(&s, "XMLEXISTS('/order[@heat = \"hot\"]/item' PASSING BY REF XD)");
        let named = plans.contains(" of T_XD");
        assert!(named || method == "XML_VALUE" || method == "XML_PRIMARY", "{method}: read in parts: {plans}");
        exec(&s, "COMMIT WORK").unwrap();
        exec(&s, "DROP INDEX T_XD").unwrap();
        exec(&s, "COMMIT WORK").unwrap();
    }
}
