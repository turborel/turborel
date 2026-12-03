//! \[DESIGN\] Queries through an adjacency, a json and each XML index run
//! in parts, each part a range of the index's own order (RULES.md D1574,
//! D1575, D1576). On up to four threads in small morsels each gives the
//! rows it gives on one, and EXPLAIN's part line names the order its index
//! is cut in.

use turborel::db::{Database, Session};

use crate::common::{exec, rows, serial_then_parallel};

/// The next of a seeded sequence of pseudo-random numbers.
fn next(state: &mut u64) -> u64 {
    *state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
    *state >> 33
}

/// Asserts that `sql` gives the same rows, some, alone and in parts, and
/// that its part's line says its index is cut by `order`s.
fn same_in_parts(s: &Session, sql: &str, order: &str) {
    let shown = same_rows(s, sql);
    assert!(shown.contains("Parallel  (degree=") && shown.contains(&format!("cut by {order}s of ")), "{sql}: {shown}");
}

/// Asserts that `sql` gives the same rows, some, alone and in parts,
/// whether the planner reads it in parts or not, and gives its plan.
fn same_rows(s: &Session, sql: &str) -> String {
    let (alone, parts, shown) = serial_then_parallel(s, sql);
    assert!(alone.as_ref().is_ok_and(|r| !r.is_empty()), "{sql}: {alone:?}");
    assert_eq!(alone, parts, "{sql}: {shown}");
    shown
}

/// Schema G of `edges` seeded edges among a few vertices, so each vertex's
/// list spans many leaves, in table E of an adjacency index kept both
/// ways and compacted.
fn graph(edges: u64) -> (Database, Session) {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION G CREATE TABLE E (ID INTEGER NOT NULL, SRC INTEGER NOT NULL, DST INTEGER NOT NULL, AMOUNT INTEGER NOT NULL)")
        .unwrap();
    let s = db.session("G");
    let mut state = 7_u64;
    let rows: Vec<String> =
        (0..edges).map(|id| format!("({id}, {}, {}, {})", next(&mut state) % 6, next(&mut state) % 40, next(&mut state) % 1_000)).collect();
    for chunk in rows.chunks(500) {
        exec(&s, &format!("INSERT INTO E VALUES {}", chunk.join(", "))).unwrap();
    }
    exec(&s, "COMMIT WORK").unwrap();
    exec(&s, "CREATE INDEX E_ADJ ON E (SRC, DST, AMOUNT) USING adjacency WITH (ADJACENCY.INCLUDE = 1)").unwrap();
    exec(&s, "COMMIT WORK").unwrap();
    (db, s)
}

/// Verifies: [DESIGN] RULES.md D1576, D1508. A read of an adjacency index
/// by a vertex's source, filtered past the index, gives alone the rows it
/// gives in parts cut by its keys, before and after maintenance compacts
/// it. A read by a prefix of the key, estimated too few rows to run in
/// parts, and one by a destination's equality, which the planner may read
/// of the table, give the rows they give alone, cut by keys when read of
/// the index in parts.
#[test]
fn an_adjacency_read_in_parts_gives_its_rows() {
    let (db, s) = graph(12_000);
    for compacted in [false, true] {
        if compacted {
            db.maintain().unwrap();
        }
        same_in_parts(&s, "SELECT ID, AMOUNT FROM E WHERE SRC = 3 AND AMOUNT > 400 ORDER BY ID", "key");
        for sql in [
            "SELECT ID FROM E WHERE SRC = 2 AND DST = 9 AND ID > 100 ORDER BY ID",
            "SELECT ID, SRC FROM E WHERE DST = 11 AND AMOUNT < 700 ORDER BY ID",
        ] {
            let shown = same_rows(&s, sql);
            assert!(
                !shown.contains("Parallel  (degree=") || !shown.contains("E_ADJ") || shown.contains("cut by keys of "),
                "{sql}: {shown}"
            );
        }
    }
}

/// Verifies: [EXTENSION] RULES.md D1574, D1508. Calls of JSON_EXISTS of a
/// filter, JSON_VALUE compared equal and JSON_CONTAINS through a json index, a
/// document no JSON text among them, each filtered past the index, give
/// alone the rows they give in parts cut by documents.
#[test]
fn a_json_read_in_parts_gives_its_rows() {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION S CREATE TABLE D (ID INTEGER NOT NULL, DOC VARCHAR(200))").unwrap();
    let s = db.session("S");
    let rows: Vec<String> = (0..6_000_u64)
        .map(|n| {
            if n % 97 == 0 {
                return format!("({n}, '{{ not json')");
            }
            format!(r#"({n}, '{{"kind":"k{}","n":{},"tags":["t{}"]}}')"#, n % 5, n % 13, n % 3)
        })
        .collect();
    for chunk in rows.chunks(500) {
        exec(&s, &format!("INSERT INTO D VALUES {}", chunk.join(", "))).unwrap();
    }
    exec(&s, "COMMIT WORK").unwrap();
    exec(&s, "CREATE INDEX D_DOC ON D (DOC) USING json").unwrap();
    exec(&s, "COMMIT WORK").unwrap();
    for sql in [
        "SELECT ID FROM D WHERE JSON_EXISTS(DOC, 'lax $ ? (@.n == 3)') AND ID > 1000 ORDER BY ID",
        "SELECT ID FROM D WHERE JSON_VALUE(DOC, 'lax $.kind') = 'k2' AND ID < 5000 ORDER BY ID",
    ] {
        same_in_parts(&s, sql, "document");
    }
    // JSON_CONTAINS raises of a document no JSON text, alone and in parts.
    let (alone, parts, shown) =
        serial_then_parallel(&s, r#"SELECT ID FROM D WHERE JSON_CONTAINS(DOC, '{"kind":"k1"}') AND ID > 10 ORDER BY ID"#);
    assert_eq!(alone, parts, "{shown}");
}

/// Verifies: [EXTENSION] RULES.md D1575, D1570, D1508. A query through
/// each XML index method, filtered past the index, gives alone the rows it
/// gives in parts cut by rows, and queries joined by AND, read of every
/// lookup, the rows they give alone. Of `xml_primary`, whose reads the
/// planner finds too dear or too cheap to run in parts, the rows are
/// compared alone. Of `xml_value`, a lookup compared with no value reads
/// every entry and is not cut, so its read is planned whole, in no part,
/// and EXPLAIN names no cut of it. It is a regression test (R-TEST-7). The
/// plan named its method's order and made the read a part, which then gave
/// way to the serial read as the index gave no cuts. The test fails
/// without the fix.
#[test]
fn an_xml_read_in_parts_gives_its_rows() {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER, X XML(DOCUMENT))").unwrap();
    let s = db.session("A");
    for first in (0..3_000_usize).step_by(300) {
        let rows: Vec<String> = (first..first + 300)
            .map(|k| {
                let gift = if k % 7 == 0 { "<gift/>" } else { "" };
                format!(
                    "({k}, XMLPARSE(DOCUMENT '<order id=\"{k}\"><item price=\"{}\">{gift}<name>n{}</name></item></order>' STRIP WHITESPACE))",
                    k % 50,
                    k % 4
                )
            })
            .collect();
        exec(&s, &format!("INSERT INTO T VALUES {}", rows.join(", "))).unwrap();
    }
    exec(&s, "COMMIT WORK").unwrap();
    for method in ["XML_PATH", "XML_VALUE", "XML_PROPERTY", "XML_PRIMARY"] {
        exec(&s, &format!("CREATE INDEX I ON T (X) USING {method}")).unwrap();
        exec(&s, "COMMIT WORK").unwrap();
        let named = "SELECT K FROM T WHERE XMLEXISTS('//item[name = \"n1\"]' PASSING BY REF X) AND K > 1500 ORDER BY K";
        // An XML_PRIMARY index's reads cost the planner more than the
        // table's scan or too little to run in parts, so of it the rows
        // are compared alone; its cuts are its unit tests' (`index::xml`).
        if method == "XML_PRIMARY" {
            same_rows(&s, named);
        } else {
            same_in_parts(&s, named, "row");
        }
        let gifts = "SELECT K FROM T WHERE XMLEXISTS('//order[.//gift]//item' PASSING BY REF X) AND K > 30 ORDER BY K";
        // Of XML_VALUE a lookup of no value reads every entry, so it is not
        // cut and its read is no part, and of XML_PRIMARY the rows are
        // compared alone, as above.
        if method == "XML_VALUE" {
            let shown = same_rows(&s, gifts);
            assert!(shown.contains("using I [xml_value]"), "{gifts}: read through the index: {shown}");
            assert!(!shown.contains("Parallel  (degree=") && !shown.contains("cut by"), "{gifts}: read whole: {shown}");
        } else if method == "XML_PRIMARY" {
            same_rows(&s, gifts);
        } else {
            same_in_parts(&s, gifts, "row");
        }
        // Queries joined by AND give in parts the rows they give alone.
        let both = "SELECT K FROM T WHERE XMLEXISTS('//item[name = \"n1\"]' PASSING BY REF X) AND XMLEXISTS('//order//gift' PASSING BY REF X) AND K < 2900 ORDER BY K";
        same_rows(&s, both);
        exec(&s, "COMMIT WORK").unwrap();
        exec(&s, "DROP INDEX I").unwrap();
        exec(&s, "COMMIT WORK").unwrap();
    }
}

/// Verifies: [DESIGN] RULES.md D1509. The calls the spread cases read in
/// the asking session's time zone, a JSON path's datetime() of a text of
/// no zone and an XQuery comparison of a dateTime of none, give other
/// values in another zone, so those cases show the zone carried to the
/// members (`server/test/spread/indexes`).
#[test]
fn the_zoned_calls_read_the_sessions_time_zone() {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION Z CREATE TABLE D (ID INTEGER NOT NULL, DOC VARCHAR(200), X XML(DOCUMENT))").unwrap();
    let s = db.session("Z");
    for h in 0..6 {
        let doc = format!(r#"{{"t":"2024-01-02 0{h}:30:00","u":"2024-01-02 02:00:00+00:00"}}"#);
        let order = format!("XMLPARSE(DOCUMENT '<order t=\"2024-01-02T0{h}:30:00\"/>' STRIP WHITESPACE)");
        exec(&s, &format!("INSERT INTO D VALUES ({h}, '{doc}', {order})")).unwrap();
    }
    exec(&s, "COMMIT WORK").unwrap();
    let json = "SELECT ID, JSON_EXISTS(DOC, 'lax $ ? (@.t.datetime() < @.u.datetime())') FROM D ORDER BY ID";
    let xml =
        "SELECT ID, XMLEXISTS('/order[xs:dateTime(@t) lt xs:dateTime(\"2024-01-02T02:00:00Z\")]' PASSING BY REF X) FROM D ORDER BY ID";
    let utc = (rows(&s, json), rows(&s, xml));
    exec(&s, "SET TIME ZONE INTERVAL '02:00' HOUR TO MINUTE").unwrap();
    let zoned = (rows(&s, json), rows(&s, xml));
    assert!(utc.0.is_ok() && utc.0 != zoned.0, "{json}: {utc:?} {zoned:?}");
    assert!(utc.1.is_ok() && utc.1 != zoned.1, "{xml}: {utc:?} {zoned:?}");
}
