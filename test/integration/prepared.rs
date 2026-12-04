//! Prepared statements and their dynamic parameters [ISO/IEC 9075:1992
//! §17]. Each `?`'s type deduced from where it stands [§17.6 GR5], refused
//! where nothing gives it one \[GR4\]; executed and opened with values cast to
//! those types [§17.9 GR5].

use crate::common::number as int;
use turborel::db::{Cursor, Database, Session};
use turborel::error::Code;
use turborel::params::ParameterType;
use turborel::value::Spelled;
use turborel::value::{DataType, Value};

mod compared;
mod specialization;

fn text(s: &str) -> Value {
    Value::Char(s.into())
}

/// Every row of `cursor`, each its values joined by commas.
fn all(mut cursor: Cursor) -> Vec<String> {
    let mut out = Vec::new();
    while let Some(r) = cursor.fetch().unwrap() {
        out.push(r.iter().map(|v| v.to_string().trim_end().to_owned()).collect::<Vec<_>>().join(","));
    }
    out
}

/// A session of X over T (K INTEGER NOT NULL, N CHARACTER(5), A DECIMAL(5,2)),
/// holding (1,'ANN',1.50), (2,'BOB',2.00), (3,'CAROL',NULL).
fn session() -> (Database, Session) {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER NOT NULL, N CHARACTER(5), A DECIMAL(5,2))").unwrap();
    let s = db.session("X");
    for row in ["1, 'ANN', 1.50", "2, 'BOB', 2.00", "3, 'CAROL', NULL"] {
        s.run(&format!("INSERT INTO T VALUES ({row})")).unwrap();
    }
    s.commit().unwrap();
    (db, s)
}

/// The rows of the query `sql`, prepared, opened with `values`.
fn query(s: &Session, sql: &str, values: &[Value]) -> Vec<String> {
    let p = s.prepare(sql).unwrap();
    assert!(p.is_query(), "{sql}");
    all(s.open_prepared(&p, values).unwrap())
}

const INT: DataType = DataType::Exact { precision: 10, scale: 0, spelled: Spelled::Numeric };

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §17.6, §17.8, §17.9 GR3, GR4,
/// GR5]. A query prepared once is described, its parameters' types those
/// its context gives each and its result's columns, and opened as often as
/// asked with values, each cast to its parameter's type, a string to a
/// number as CAST does.
#[test]
fn a_prepared_query_is_described_and_opened_with_values() {
    let (_db, s) = session();
    let p = s.prepare("SELECT K, N, A FROM T WHERE K = ? OR A > ? ORDER BY K").unwrap();
    let types: Vec<DataType> = p.inputs().iter().map(|t| t.clone().data_type()).collect();
    assert_eq!((types[0].clone(), types[0].to_string().as_str()), (INT, "INTEGER"), "the column's type, as written");
    assert_eq!(types[1].to_string(), DataType::Exact { precision: 5, scale: 2, spelled: Spelled::Decimal }.to_string());
    let named: Vec<Option<&str>> = p.columns().iter().map(|c| c.name.as_deref()).collect();
    assert_eq!(named, [Some("K"), Some("N"), Some("A")]);
    assert_eq!(all(s.open_prepared(&p, &[int(1), int(5)]).unwrap()), ["1,ANN,1.50"]);
    assert_eq!(all(s.open_prepared(&p, &[text(" 3 "), Value::Approx(1.9)]).unwrap()), ["2,BOB,2.00", "3,CAROL,NULL"]);
    assert_eq!(p.sql(), "SELECT K, N, A FROM T WHERE K = ? OR A > ? ORDER BY K");
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §17.6 GR5h, i, j, k, l, m, q,
/// r, s, t]. A `?` takes the type of the other operand of an arithmetic
/// operator [h] or a comparison [m], of BETWEEN's [m], of an IN list's
/// value [r], of a subquery's column [q, t], of a CAST's target [i], of
/// COALESCE's first operand [j], of the first WHEN operand [k] and of
/// NULLIF's other [l]; in LIKE, CHARACTER VARYING of the longest length
/// [s]. Its value cast to it [§17.9 GR5g], unpadded, a number as its
/// literal, and a string past 32767 characters refused with 07006, not cut
/// to the longest length (RULES.md D3365).
#[test]
fn a_parameter_takes_its_type_from_where_it_stands() {
    let (_db, s) = session();
    assert_eq!(query(&s, "SELECT K + ? FROM T WHERE K = 1", &[int(10)]), ["11"]);
    assert_eq!(query(&s, "SELECT K FROM T WHERE K BETWEEN ? AND ? ORDER BY K", &[int(2), int(3)]), ["2", "3"]);
    assert_eq!(query(&s, "SELECT K FROM T WHERE ? BETWEEN K AND 9 ORDER BY K", &[int(2)]), ["1", "2"]);
    assert_eq!(query(&s, "SELECT K FROM T WHERE K IN (?, ?) ORDER BY K", &[int(3), int(1)]), ["1", "3"]);
    assert_eq!(query(&s, "SELECT K FROM T WHERE ? IN (2, K) ORDER BY K", &[int(2)]), ["1", "2", "3"]);
    assert_eq!(query(&s, "SELECT K FROM T WHERE ? IN (SELECT K FROM T WHERE K > 2)", &[int(3)]), ["1", "2", "3"]);
    assert_eq!(query(&s, "SELECT K FROM T WHERE ? > ALL (SELECT K FROM T) ", &[int(9)]).len(), 3);
    assert_eq!(query(&s, "SELECT CAST(? AS INTEGER) FROM T WHERE K = 1", &[text("42")]), ["42"]);
    assert_eq!(query(&s, "SELECT COALESCE(A, ?) FROM T WHERE K = 3", &[Value::Approx(9.5)]), ["9.50"]);
    assert_eq!(query(&s, "SELECT CASE K WHEN 1 THEN 'one' WHEN ? THEN 'two' END FROM T WHERE K = 2", &[int(2)]), ["two"]);
    assert_eq!(query(&s, "SELECT NULLIF(K, ?) FROM T WHERE K = 2", &[int(2)]), ["NULL"]);
    assert_eq!(query(&s, "SELECT K FROM T WHERE N LIKE ? ORDER BY K", &[text("%O%")]), ["2", "3"]);
    assert_eq!(query(&s, "SELECT K FROM T WHERE N LIKE ?", &[int(5)]).len(), 0, "a number, as its literal");
    assert_eq!(query(&s, "SELECT K FROM T WHERE N LIKE ?", &[Value::Null]).len(), 0, "unknown");
    let like = s.prepare("SELECT K FROM T WHERE N LIKE ?").unwrap();
    let past = s.open_prepared(&like, &[text(&format!("{}B", "%".repeat(32_767)))]).map(|_| ()).unwrap_err();
    assert_eq!(past.sqlstate().as_str(), "07006", "never cut, the B gone");
    assert_eq!(query(&s, "SELECT K FROM T WHERE (K, N) = (?, ?)", &[int(1), text("ANN")]), ["1"]);
}

/// The types the parameters of `sql` are described with.
fn described(s: &Session, sql: &str) -> Vec<String> {
    s.prepare(sql).unwrap().inputs().iter().map(|t| t.clone().data_type().to_string()).collect()
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §17.6 GR5f, g, n; §6.14, §6.15,
/// §8.11]. Beside a date a `?` that adds to it is an interval of years and
/// months, beside a time or timestamp one of days and seconds [f]; after an
/// interval that multiplies or divides, a whole number [g]; beginning a
/// period of OVERLAPS, the other's first element's type, or if both do,
/// TIMESTAMP WITH TIME ZONE [n]. Each runs with a value of that type.
#[test]
fn a_parameter_beside_a_datetime_or_an_interval() {
    let (_db, s) = session();
    let year = "INTERVAL YEAR(9) TO MONTH";
    let day = "INTERVAL DAY(9) TO SECOND(6)";
    assert_eq!(described(&s, "SELECT DATE '2024-01-31' + ? FROM T"), [year]);
    assert_eq!(described(&s, "SELECT ? + DATE '2024-01-31' FROM T"), [year]);
    assert_eq!(described(&s, "SELECT DATE '2024-01-31' - ? FROM T"), [year]);
    assert_eq!(described(&s, "SELECT TIMESTAMP '2024-01-31 10:00:00' + ? FROM T"), [day]);
    assert_eq!(described(&s, "SELECT TIME '10:00:00' - ? FROM T"), [day]);
    assert_eq!(described(&s, "SELECT INTERVAL '1' DAY * ? FROM T"), ["NUMERIC(18,0)"]);
    assert_eq!(described(&s, "SELECT INTERVAL '1' DAY / ? FROM T"), ["NUMERIC(18,0)"]);
    let zoned = "TIMESTAMP(6) WITH TIME ZONE";
    assert_eq!(described(&s, "SELECT K FROM T WHERE (?, INTERVAL '1' DAY) OVERLAPS (DATE '2024-01-01', DATE '2024-01-05')"), ["DATE"]);
    assert_eq!(described(&s, "SELECT K FROM T WHERE (DATE '2024-01-01', DATE '2024-01-05') OVERLAPS (?, INTERVAL '1' DAY)"), ["DATE"]);
    assert_eq!(described(&s, "SELECT K FROM T WHERE (?, INTERVAL '1' DAY) OVERLAPS (?, INTERVAL '1' DAY)"), [zoned, zoned]);
    assert_eq!(query(&s, "SELECT DATE '2024-01-15' + ? FROM T WHERE K = 1", &[text("1-1")]), ["2025-02-15"]);
    assert_eq!(query(&s, "SELECT ? + DATE '2024-01-15' FROM T WHERE K = 1", &[text("0-1")]), ["2024-02-15"]);
    assert_eq!(query(&s, "SELECT TIMESTAMP '2024-01-15 10:00:00' - ? FROM T WHERE K = 1", &[text("1 01:00:00")]), ["2024-01-14 09:00:00"]);
    assert_eq!(
        query(&s, "SELECT TIME '10:00:00' + ? FROM T WHERE K = 1", &[text("1 01:00:00")]),
        ["11:00:00"],
        "a day moves no time of day"
    );
    assert_eq!(query(&s, "SELECT K FROM T WHERE K = 1 AND INTERVAL '2' DAY * ? = INTERVAL '6' DAY", &[int(3)]), ["1"]);
    assert_eq!(query(&s, "SELECT K FROM T WHERE K = 1 AND INTERVAL '6' DAY / ? = INTERVAL '2' DAY", &[int(3)]), ["1"]);
    let inside = "SELECT K FROM T WHERE K = 1 AND (?, INTERVAL '1' DAY) OVERLAPS (DATE '2024-01-01', DATE '2024-01-05')";
    assert_eq!(query(&s, inside, &[text("2024-01-02")]), ["1"]);
    assert_eq!(query(&s, inside, &[text("2024-02-02")]).len(), 0);
    let both = "SELECT K FROM T WHERE K = 1 AND (?, INTERVAL '1' HOUR) OVERLAPS (?, INTERVAL '1' HOUR)";
    let at = |hour: &str| text(&format!("2024-01-02 {hour}:00:00+00:00"));
    assert_eq!(query(&s, both, &[at("10"), at("10")]), ["1"]);
    assert_eq!(query(&s, both, &[at("10"), at("12")]).len(), 0);
    assert_eq!(s.prepare("SELECT ? - DATE '2024-01-15' FROM T").err().map(|e| e.code), Some(Code::SyntaxRule), "GR5h: two datetimes");
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §17.6 GR5b, c, d]. A string
/// function says what type a `?` takes as its argument. It is CHARACTER VARYING
/// for CHAR_LENGTH, POSITION's operands and concatenation's, NUMERIC(P,0)
/// for SUBSTRING's start and length.
#[test]
fn a_function_gives_its_parameters_their_types() {
    let (_db, s) = session();
    assert_eq!(query(&s, "SELECT CHAR_LENGTH(?) FROM T WHERE K = 1", &[text("four")]), ["4"]);
    assert_eq!(query(&s, "SELECT POSITION(? IN N) FROM T WHERE K = 3", &[text("RO")]), ["3"]);
    assert_eq!(query(&s, "SELECT ? || 'B' FROM T WHERE K = 1", &[text("A")]), ["AB"]);
    assert_eq!(query(&s, "SELECT SUBSTRING(N FROM ? FOR ?) FROM T WHERE K = 3", &[int(2), int(3)]), ["ARO"]);
    let p = s.prepare("SELECT CHAR_LENGTH(?) FROM T").unwrap();
    assert_eq!(p.inputs(), [ParameterType::Varying]);
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §17.6 GR5u, w; §17.10]
/// [ISO/IEC 9075-2:2023 §20.7 GR5a xix 1 A] RULES.md D390. A `?` of an
/// INSERT's table value constructor takes its column's type, whatever the
/// other rows hold; an UPDATE's SET `?` its column's [w];
/// SET SCHEMA's, CHARACTER VARYING [u]; each executed as often as asked,
/// its completion as `execute` gives it; a schema definition, prepared, is
/// processed as `direct` does.
#[test]
fn prepared_writes_take_their_columns_types() {
    let (db, s) = session();
    let shown = |p: &turborel::db::Prepared| p.inputs().iter().map(|t| t.clone().data_type().to_string()).collect::<Vec<_>>();
    let insert = s.prepare("INSERT INTO T VALUES (?, ?, ?), (5, 'EVE', ?)").unwrap();
    assert_eq!(shown(&insert), ["INTEGER", "CHARACTER(5)", "DECIMAL(5,2)", "DECIMAL(5,2)"], "xix 1 A");
    let all_dynamic = s.prepare("INSERT INTO T VALUES (?, ?, ?)").unwrap();
    assert_eq!(shown(&all_dynamic), ["INTEGER", "CHARACTER(5)", "DECIMAL(5,2)"], "xix 1 A");
    s.execute_prepared(&insert, &[int(4), text("DAN"), Value::Approx(4.25), int(5)]).unwrap();
    let update = s.prepare("UPDATE T SET A = ? WHERE K = ?").unwrap();
    s.execute_prepared(&update, &[Value::Null, int(4)]).unwrap();
    let missing = s.execute_prepared(&update, &[int(1), int(99)]).unwrap();
    assert_eq!(missing.sqlcode(), 100, "no row");
    assert_eq!(query(&s, "SELECT K, N, A FROM T WHERE K > ? ORDER BY K", &[int(3)]), ["4,DAN,NULL", "5,EVE,5.00"]);
    let delete = s.prepare("DELETE FROM T WHERE N = ?").unwrap();
    s.execute_prepared(&delete, &[text("EVE")]).unwrap();
    assert_eq!(query(&s, "SELECT COUNT(*) FROM T WHERE K >= ?", &[int(4)]), ["1"]);
    let defined = db.session("Y").prepare("CREATE SCHEMA AUTHORIZATION Y CREATE TABLE U (K INTEGER)").unwrap();
    assert!(!defined.is_query() && defined.inputs().is_empty());
    db.session("Y").execute_prepared(&defined, &[]).unwrap();
    assert_eq!(all(db.session("Y").open_cursor("SELECT COUNT(*) FROM U").unwrap()), ["0"]);
    let schema = s.prepare("SET SCHEMA ?").unwrap();
    assert_eq!(schema.inputs(), [ParameterType::Varying]);
    s.execute_prepared(&schema, &[text("X")]).unwrap();
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §17.6 GR4]. A `?` where nothing
/// gives it a type is refused as the statement is prepared (SQLSTATE
/// 42000). In a select list [b], as both operands of one operator [c], with
/// a sign [d], as a set function's argument [e], in IS NULL [f], as
/// COALESCE's first operand or the first WHEN operand [h], on both sides
/// of a comparison or BETWEEN [i], as a table value constructor's value in
/// every row outside an INSERT [j], as IN's value and its list's first
/// [k], as both of POSITION's operands [l], of UPPER [n], TRIM [o] and
/// SUBSTRING's string [p]; and where GR5 gives none, as every result of a
/// CASE and a setting's value. BIT_LENGTH's is CHARACTER VARYING; beside a
/// binary string, one of || is BINARY VARYING; a CASE result beside a
/// string result is CHARACTER VARYING (RULES.md D3363).
#[test]
fn a_parameter_with_no_type_is_refused() {
    let (_db, s) = session();
    let refused = [
        "SELECT ? FROM T",
        "SELECT K FROM T WHERE ? + ? = 1",
        "SELECT K FROM T WHERE -? = K",
        "SELECT COUNT(?) FROM T",
        "SELECT K FROM T WHERE ? IS NULL",
        "SELECT COALESCE(?, A) FROM T",
        "SELECT CASE K WHEN ? THEN 1 END FROM T",
        "SELECT K FROM T WHERE ? = ?",
        "SELECT K FROM T WHERE ? BETWEEN ? AND 3",
        "VALUES (?)",
        "SELECT K FROM T WHERE ? IN (?, 1)",
        "SELECT POSITION(? IN ?) FROM T",
        "SELECT UPPER(?) FROM T",
        "SELECT TRIM(?) FROM T",
        "SELECT SUBSTRING(? FROM 1) FROM T",
        "SELECT ? || ? FROM T",
        "SELECT CASE WHEN K = 1 THEN ? ELSE ? END FROM T",
        "SET LOCKS.WAIT = ?",
    ];
    for sql in refused {
        let e = s.prepare(sql).unwrap_err();
        assert_eq!((e.code, e.sqlstate().as_str()), (Code::SyntaxRule, "42000"), "{sql}: {e}");
    }
    // [GR5b] BIT_LENGTH's `?` is CHARACTER VARYING; beside a binary
    // string, a `?` of || is BINARY VARYING of the longest length.
    let bits = s.prepare("SELECT BIT_LENGTH(?) FROM T").unwrap();
    assert_eq!(bits.inputs(), [ParameterType::Varying]);
    let joined = s.prepare("SELECT X'AB' || ? FROM T").unwrap();
    assert_eq!(joined.inputs(), [ParameterType::Of(DataType::VarBinary { length: turborel::value::MAX_BINARY_LENGTH })]);
    // [ISO/IEC 9075-2:2023 §20.7 GR5a xvii] (RULES.md D3363) A CASE's `?`
    // result takes the other results' type, widened; all `?`s take none.
    let result = s.prepare("SELECT CASE WHEN K = 1 THEN ? ELSE 'b' END FROM T").unwrap();
    assert_eq!(result.inputs(), [ParameterType::Of(DataType::varying(turborel::value::MAX_CHARACTER_LENGTH))]);
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §6.2 SR2, §17.6 GR4a, §17.9
/// GR5a, f, §17.10 GR2, §17.13 GR2]. A `?` outside a prepared statement is
/// refused (SQLCODE -103); OPEN, FETCH and CLOSE are not preparable
/// (42000); values not one for each parameter (07001), a query
/// executed (07003) and another statement opened as a cursor (07005) are
/// dynamic SQL errors (SQLCODE -921); a value CAST cannot make of the type,
/// CAST's error.
#[test]
fn prepared_statements_are_refused_saying_why() {
    let (_db, s) = session();
    assert_eq!(s.run("DELETE FROM T WHERE K = ?").err().map(|e| e.code), Some(Code::SyntaxRule));
    assert_eq!(s.open_cursor("SELECT K FROM T WHERE K = ?").err().map(|e| e.code), Some(Code::SyntaxRule));
    for sql in ["OPEN C", "FETCH C INTO P", "CLOSE C"] {
        assert_eq!(s.prepare(sql).err().map(|e| e.sqlstate().to_string()).as_deref(), Some("42000"), "{sql}");
    }
    let q = s.prepare("SELECT K FROM T WHERE K = ?").unwrap();
    let w = s.prepare("DELETE FROM T WHERE K = ?").unwrap();
    let state = |e: turborel::error::SqlError| (e.code, e.sqlstate().to_string());
    assert_eq!(s.open_prepared(&q, &[]).err().map(state), Some((Code::Dynamic, "07001".to_owned())));
    assert_eq!(s.open_prepared(&q, &[int(1), int(2)]).err().map(state), Some((Code::Dynamic, "07001".to_owned())));
    assert_eq!(s.execute_prepared(&q, &[int(1)]).err().map(state), Some((Code::Dynamic, "07003".to_owned())));
    assert_eq!(s.open_prepared(&w, &[int(1)]).err().map(state), Some((Code::Dynamic, "07005".to_owned())));
    assert_eq!(s.open_prepared(&q, &[text("one")]).err().map(state), Some((Code::Data, "22018".to_owned())), "CAST's");
    assert_eq!(s.execute_prepared(&w, &[int(1)]).unwrap().sqlcode(), 0, "values right, it runs");
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §17.9 GR5f] RULES.md D1160. A
/// value CAST cannot make of its parameter's type raises CAST's error at
/// OPEN, by the executor and by a direct range read alike, whether the
/// query's plan is made with its values, as at its first opening, or kept
/// once learned, which reads its values where they are; the statistics
/// never gathered, so the plan learned is never learned again.
#[test]
fn a_value_that_does_not_cast_raises_at_open_whether_the_plan_is_kept_or_not() {
    let db = Database::new();
    db.set_job_policy(turborel::threads::JobPolicy::Manual).unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE R (W INTEGER NOT NULL, K INTEGER NOT NULL, PRIMARY KEY (W, K))").unwrap();
    let s = db.session("X");
    let rows: Vec<String> = (1..=2).flat_map(|w| (1..=100).map(move |k| format!("({w}, {k})"))).collect();
    s.run(&format!("INSERT INTO R VALUES {}", rows.join(", "))).unwrap();
    s.commit().unwrap();
    let opened = |p: &turborel::db::Prepared, values: &[Value]| match s.open_prepared(p, values) {
        Ok(mut c) => loop {
            match c.fetch() {
                Ok(Some(_)) => {}
                Ok(None) => break "end".to_owned(),
                Err(e) => break format!("error at fetch {}", e.sqlstate()),
            }
        },
        Err(e) => format!("error at open {}", e.sqlstate()),
    };
    for how in ["ON", "OFF"] {
        s.run(&format!("SET EXECUTOR.POINT_OPERATIONS = '{how}'")).unwrap();
        let p = s.prepare("SELECT K FROM R WHERE W = ? AND K < ?").unwrap();
        assert_eq!(opened(&p, &[text("x"), int(4)]), "error at open 22018", "{how}, planned with its values");
        for k in 2..=13 {
            assert_eq!(opened(&p, &[int(k % 2 + 1), int(k)]), "end", "{how}");
        }
        assert_eq!(opened(&p, &[text("x"), int(4)]), "error at open 22018", "{how}, its plan kept");
        assert_eq!(opened(&p, &[int(1), text("y")]), "error at open 22018", "{how}, the bound's value");
        assert_eq!(opened(&p, &[Value::Null, int(4)]), "end", "{how}, a null casts");
    }
}
