//! \[DESIGN\] A key column bounded by an uncorrelated scalar subquery, or
//! by a sum or difference of one, is read by an index range, the
//! subquery evaluated once as the scan opens (RULES.md D4110 to D4113).
//! An order-entry workload's stock level query written as one statement
//! reads its district's last twenty orders' lines by the order lines' key
//! and probes the stock by its key for each. Its rows are those of the
//! statement written with the subquery's value, and of the same statement
//! over a copy of the order lines with no key, whose subquery a filter
//! judges.

use turborel::db::{Database, Session};
use turborel::params::Params;
use turborel::threads::JobPolicy;

use crate::common::{failed, number as int, rows};

/// Items, and orders in each district, enough that the order lines and
/// the stock are far larger than the lines of a district's last twenty
/// orders and their stock.
const ITEMS: i64 = 20_000;
const ORDERS: i64 = 400;

/// The tables, ORDER_COPY the order lines again with no key.
const TABLES: [&str; 4] = [
    "CREATE TABLE DISTRICT (D_W_ID INTEGER NOT NULL, D_ID SMALLINT NOT NULL, D_NEXT_O_ID INTEGER, CONSTRAINT DISTRICT_I1 PRIMARY KEY (D_W_ID, D_ID))",
    "CREATE TABLE ORDER_LINE (OL_W_ID INTEGER NOT NULL, OL_D_ID SMALLINT NOT NULL, OL_O_ID INTEGER NOT NULL, OL_NUMBER SMALLINT NOT NULL, OL_I_ID INTEGER, CONSTRAINT ORDER_LINE_I1 PRIMARY KEY (OL_W_ID, OL_D_ID, OL_O_ID, OL_NUMBER))",
    "CREATE TABLE ORDER_COPY (OL_W_ID INTEGER NOT NULL, OL_D_ID SMALLINT NOT NULL, OL_O_ID INTEGER NOT NULL, OL_NUMBER SMALLINT NOT NULL, OL_I_ID INTEGER)",
    "CREATE TABLE STOCK (S_W_ID INTEGER NOT NULL, S_I_ID INTEGER NOT NULL, S_QUANTITY SMALLINT, CONSTRAINT STOCK_I1 PRIMARY KEY (S_W_ID, S_I_ID))",
];

/// One warehouse of ten districts loaded, its statistics gathered, in
/// schema ORDER_ENTRY. Districts 1 to 7 take their next order after the
/// last, district 8 its first, district 9 its 21st, and district 10 has no
/// next order.
fn loaded() -> (Database, Session) {
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION ORDER_ENTRY").unwrap();
    let s = db.session("ORDER_ENTRY");
    for t in TABLES {
        s.run(t).unwrap();
        s.commit().unwrap();
    }
    db.set_job_policy(JobPolicy::Automatic).unwrap();
    s.run(&format!(
        "INSERT INTO DISTRICT VALUES (1, 1, {next}), (1, 2, {next}), (1, 3, {next}), (1, 4, {next}), (1, 5, {next}), (1, 6, {next}), \
         (1, 7, {next}), (1, 8, 1), (1, 9, 21), (1, 10, NULL)",
        next = ORDERS + 1
    ))
    .unwrap();
    s.run("CREATE TABLE DIGIT (D INTEGER NOT NULL)").unwrap();
    s.run("INSERT INTO DIGIT VALUES (0), (1), (2), (3), (4), (5), (6), (7), (8), (9)").unwrap();
    s.run("CREATE TABLE N (N INTEGER NOT NULL)").unwrap();
    s.run(&format!(
        "INSERT INTO N SELECT * FROM (SELECT A.D * 10000 + B.D * 1000 + C.D * 100 + E.D * 10 + F.D + 1 AS N FROM DIGIT A, DIGIT B, DIGIT C, DIGIT E, DIGIT F) AS G \
         WHERE N <= {ITEMS}"
    ))
    .unwrap();
    s.run("INSERT INTO STOCK SELECT 1, N, MOD(N, 90) + 10 FROM N").unwrap();
    s.run(&format!(
        "INSERT INTO ORDER_LINE SELECT 1, D_ID, O.N, L.N, MOD(O.N * L.N * 7, {ITEMS}) + 1 FROM DISTRICT, N AS O, N AS L \
         WHERE O.N <= {ORDERS} AND L.N <= 5"
    ))
    .unwrap();
    s.run("INSERT INTO ORDER_COPY SELECT * FROM ORDER_LINE").unwrap();
    s.run("DROP TABLE N RESTRICT").unwrap();
    s.run("DROP TABLE DIGIT RESTRICT").unwrap();
    s.commit().unwrap();
    db.maintain().unwrap();
    (db, s)
}

/// District `d`'s next order number, as a subquery.
fn next_of(d: &str) -> String {
    format!("(SELECT D_NEXT_O_ID FROM DISTRICT WHERE D_W_ID = 1 AND D_ID = {d})")
}

/// The stock level query of `lines` for district `d`, its next order
/// number `next`, and the threshold 15.
fn stock_level(lines: &str, d: i64, next: &str) -> String {
    format!(
        "SELECT COUNT(DISTINCT S_I_ID) FROM {lines} JOIN STOCK ON S_I_ID = OL_I_ID AND S_W_ID = OL_W_ID \
         WHERE OL_W_ID = 1 AND OL_D_ID = {d} AND OL_O_ID < {next} AND OL_O_ID >= {next} - 20 AND S_QUANTITY < 15"
    )
}

/// The physical plan of `sql`, by EXPLAIN.
fn physical(s: &Session, sql: &str) -> String {
    let plan = s.explain(sql, &Params::new()).unwrap();
    s.commit().unwrap();
    plan.split("-- physical:").nth(1).unwrap_or_default().to_owned()
}

/// District `d`'s next order number as a literal, NULL if it has none.
fn literal_next(s: &Session, d: i64) -> String {
    let next = rows(s, &format!("SELECT COALESCE(CAST(D_NEXT_O_ID AS VARCHAR(12)), 'NULL') FROM DISTRICT WHERE D_W_ID = 1 AND D_ID = {d}"));
    let next = next.unwrap().first().map_or_else(|| "NULL".to_owned(), |n| n.trim().trim_matches('\'').to_owned());
    if next == "NULL" { "CAST(NULL AS INTEGER)".to_owned() } else { next }
}

/// Verifies: [DESIGN] RULES.md D4110, D4112. The stock level query written
/// as one statement reads the district's last twenty orders' lines by an
/// index range of the order lines' key, bounded by the subquery and its
/// difference, and probes the stock by its key for each line, with no hash
/// join and no scan of either table. Over the copy with no key, the
/// subquery stays in the filter of a scan.
#[test]
fn stock_level_reads_a_range_bounded_by_a_subquery() {
    let (_db, s) = loaded();
    let literal = physical(&s, &stock_level("ORDER_LINE", 3, &(ORDERS + 1).to_string()));
    println!("{literal}");
    let plan = physical(&s, &stock_level("ORDER_LINE", 3, &next_of("3")));
    println!("{plan}");
    assert!(plan.contains("IndexScan ORDER_ENTRY.ORDER_LINE"), "{plan}");
    assert!(plan.contains("IndexNestedLoop ORDER_ENTRY.STOCK"), "{plan}");
    assert!(!plan.contains("HashJoin") && !plan.contains("SeqScan"), "{plan}");
    let copy = physical(&s, &stock_level("ORDER_COPY", 3, &next_of("3")));
    assert!(copy.contains("SeqScan ORDER_ENTRY.ORDER_COPY"), "{copy}");
}

/// Verifies: [DESIGN] RULES.md D4111. The stock level query's count, for
/// each district, by the subquery is the count by the subquery's value
/// written as a literal, and the count over the copy with no key. District
/// 8 takes its first order next, so no line is below it, district 9 has
/// twenty lines below and none before, and district 10's null reads none.
#[test]
fn stock_level_counts_as_written_with_the_value() {
    let (_db, s) = loaded();
    for d in 1..=10 {
        let by_subquery = rows(&s, &stock_level("ORDER_LINE", d, &next_of(&d.to_string()))).unwrap();
        let by_literal = rows(&s, &stock_level("ORDER_LINE", d, &literal_next(&s, d))).unwrap();
        let by_filter = rows(&s, &stock_level("ORDER_COPY", d, &next_of(&d.to_string()))).unwrap();
        assert_eq!(by_subquery, by_literal, "district {d}");
        assert_eq!(by_subquery, by_filter, "district {d}");
    }
    assert_eq!(rows(&s, &stock_level("ORDER_LINE", 10, &next_of("10"))).unwrap(), vec!["0"]);
}

/// The lines of district `d` whose order number is `op` the next order
/// number of district `of` shifted by `by`, as `lines` holds them, sorted.
fn compared(s: &Session, lines: &str, (op, by): (&str, i64), (d, of): (i64, &str)) -> Vec<String> {
    let sql = format!(
        "SELECT OL_O_ID, OL_NUMBER FROM {lines} WHERE OL_W_ID = 1 AND OL_D_ID = {d} AND OL_O_ID {op} {} + {by} ORDER BY 1, 2",
        next_of(of)
    );
    rows(s, &sql).unwrap_or_else(|e| panic!("{sql}: {e:?}"))
}

/// Verifies: [DESIGN] RULES.md D4110, D4111. A key column compared by each
/// of `<`, `<=`, `=`, `>=` and `>` with a subquery shifted to each side of
/// the first and the last order, and with a subquery of no row or a null,
/// keeps the rows the copy with no key keeps.
#[test]
fn each_operator_keeps_the_rows_a_filter_keeps() {
    let (_db, s) = loaded();
    for op in ["<", "<=", "=", ">=", ">"] {
        for by in [-ORDERS - 1, -ORDERS, -ORDERS + 1, -1, 0, 1] {
            for of in ["1", "8", "9", "10", "99"] {
                let keyed = compared(&s, "ORDER_LINE", (op, by), (2, of));
                assert_eq!(keyed, compared(&s, "ORDER_COPY", (op, by), (2, of)), "{op} {of} + {by}");
            }
        }
    }
    assert!(compared(&s, "ORDER_LINE", ("<", 0), (2, "99")).is_empty(), "no row is a null");
}

/// Verifies: [DESIGN] RULES.md D4110, D4113. A whole unique key held equal
/// to a subquery is read by its index, not as a point read, and finds the
/// row of the subquery's value, as written and as prepared.
#[test]
fn a_whole_key_equal_to_a_subquery_finds_its_row() {
    let (_db, s) = loaded();
    let sql = format!("SELECT S_QUANTITY FROM STOCK WHERE S_W_ID = 1 AND S_I_ID = {}", next_of("9"));
    assert!(physical(&s, &sql).contains("IndexScan ORDER_ENTRY.STOCK"), "{}", physical(&s, &sql));
    assert_eq!(rows(&s, &sql).unwrap(), vec!["31"]);
    let p = s
        .prepare(
            "SELECT S_QUANTITY FROM STOCK WHERE S_W_ID = 1 AND S_I_ID = (SELECT D_NEXT_O_ID FROM DISTRICT WHERE D_W_ID = 1 AND D_ID = ?)",
        )
        .unwrap();
    for (d, want) in [(9, Some("31")), (8, Some("11")), (1, Some("51")), (10, None), (9, Some("31"))] {
        let mut c = s.open_prepared(&p, &[int(d)]).unwrap();
        let row = c.fetch().unwrap();
        assert_eq!(row.as_ref().and_then(|r| r.first()).map(ToString::to_string).as_deref(), want, "district {d}");
        drop(c);
        s.commit().unwrap();
    }
}

/// Verifies: [DESIGN] RULES.md D4110, D4111. A subquery bounding the key
/// that gives two rows raises its cardinality error, keyed or not, and one
/// in a prepared statement, of a `?`, gives each execution's rows.
#[test]
fn a_subquery_bound_raises_its_errors_and_takes_parameters() {
    let (_db, s) = loaded();
    for lines in ["ORDER_LINE", "ORDER_COPY"] {
        let sql =
            format!("SELECT COUNT(*) FROM {lines} WHERE OL_W_ID = 1 AND OL_D_ID = 1 AND OL_O_ID < (SELECT D_NEXT_O_ID FROM DISTRICT)");
        assert_eq!(failed(&s, &sql).sqlcode(), -811, "{lines}");
        s.rollback().unwrap();
    }
    let sql = "SELECT COUNT(*) FROM ORDER_LINE WHERE OL_W_ID = 1 AND OL_D_ID = 2 \
               AND OL_O_ID >= (SELECT D_NEXT_O_ID FROM DISTRICT WHERE D_W_ID = 1 AND D_ID = ?) - ?";
    let p = s.prepare(sql).unwrap();
    for (d, back, want) in [(1, 20, "100"), (9, 5, "1925"), (10, 5, "0"), (99, 5, "0"), (9, 21, "2000"), (1, 300, "1500")] {
        let mut c = s.open_prepared(&p, &[int(d), int(back)]).unwrap();
        let row = c.fetch().unwrap().unwrap();
        assert_eq!(row.first().map(ToString::to_string).as_deref(), Some(want), "district {d} back {back}");
        drop(c);
        s.commit().unwrap();
    }
}

/// Verifies: [DESIGN] RULES.md D4111. An index of a column holding nulls,
/// probed by a run-time constant whose value is null, finds no row by any
/// operator, its nulls among them, as no comparison with a null is true.
#[test]
fn a_null_bound_finds_no_null_key() {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION ORDER_ENTRY").unwrap();
    let s = db.session("ORDER_ENTRY");
    s.run("CREATE TABLE NEXT_KEY (ID INTEGER NOT NULL PRIMARY KEY, NEXT_K INTEGER)").unwrap();
    s.run("INSERT INTO NEXT_KEY VALUES (1, NULL), (2, 7)").unwrap();
    s.run("CREATE TABLE HELD (K INTEGER, V INTEGER)").unwrap();
    s.commit().unwrap();
    s.run("CREATE INDEX HELD_K ON HELD (K)").unwrap();
    s.commit().unwrap();
    s.run(
        "INSERT INTO HELD WITH RECURSIVE N (I) AS (VALUES (CAST(1 AS INTEGER)) UNION ALL SELECT I + 1 FROM N WHERE I < 2000) \
         SELECT CASE WHEN MOD(I, 2) = 0 THEN CAST(NULL AS INTEGER) ELSE I END, I FROM N",
    )
    .unwrap();
    s.commit().unwrap();
    let equal = "SELECT COUNT(*) FROM HELD WHERE K = (SELECT NEXT_K FROM NEXT_KEY WHERE ID = 1)";
    assert!(physical(&s, equal).contains("ORDER_ENTRY.HELD using ORDER_ENTRY.HELD_K"), "{}", physical(&s, equal));
    for op in ["<", "<=", "=", ">=", ">"] {
        let sql = format!("SELECT COUNT(*) FROM HELD WHERE K {op} (SELECT NEXT_K FROM NEXT_KEY WHERE ID = 1)");
        assert_eq!(rows(&s, &sql).unwrap(), vec!["0"], "{op}");
    }
    let seven = "SELECT COUNT(*) FROM HELD WHERE K = (SELECT NEXT_K FROM NEXT_KEY WHERE ID = 2)";
    assert_eq!(rows(&s, seven).unwrap(), vec!["1"]);
}
