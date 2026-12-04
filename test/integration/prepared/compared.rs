//! A `?` compared with a string, or whose type is combined with one's, takes
//! a type that never cuts its value (RULES.md D3360, D3362), and one
//! assigned takes its site's type (RULES.md D3361). Regression tests of the
//! statements that compare a `?` with '', where `? = ''` took CHARACTER(0)
//! and so was true of any value.

use turborel::db::{Completion, Database, Session};
use turborel::error::SqlState;
use turborel::params::Params;
use turborel::value::{Binary, DataType, MAX_BINARY_LENGTH, MAX_CHARACTER_LENGTH, Value};

use super::{all, text};

/// A session of ANN over T (ORGANIZATION VARCHAR(20), N
/// INTEGER), holding ('a',1), ('b',2), ('c',3), and U (ORGANIZATION
/// VARCHAR(20), B VARBINARY(4), F BINARY(2)), holding ('b', X'01020304',
/// X'01').
fn organizations() -> (Database, Session) {
    let db = Database::new();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION ANN CREATE TABLE T (ORGANIZATION VARCHAR(20), N INTEGER) \
         CREATE TABLE U (ORGANIZATION VARCHAR(20), B VARBINARY(4), F BINARY(2))",
    )
    .unwrap();
    let s = db.session("ANN");
    s.run("INSERT INTO T VALUES ('a',1),('b',2),('c',3)").unwrap();
    s.run("INSERT INTO U VALUES ('b', X'01020304', X'01')").unwrap();
    s.commit().unwrap();
    (db, s)
}

/// The rows of the query `sql` prepared and opened with `values`, the same
/// each of three executions, the first bound with the values and the later
/// ones from the plan kept, and its parameters' types as described.
fn thrice(s: &Session, sql: &str, values: &[Value]) -> (Vec<String>, Vec<DataType>) {
    let p = s.prepare(sql).unwrap();
    let first = all(s.open_prepared(&p, values).unwrap());
    for run in 2..=3 {
        assert_eq!(all(s.open_prepared(&p, values).unwrap()), first, "{sql}: execution {run}");
        assert_eq!(s.warning(), None, "{sql}: nothing is cut");
    }
    (first, p.inputs().iter().map(|t| t.clone().data_type()).collect())
}

/// The rows of the query `sql`, prepared, as `thrice` runs it.
fn rows(s: &Session, sql: &str, values: &[Value]) -> Vec<String> {
    thrice(s, sql, values).0
}

const LONGEST: DataType = DataType::varying(MAX_CHARACTER_LENGTH);

/// Verifies: [ISO/IEC 9075-2:2023 §20.7 GR5a xxi, §20.11 GR6c ii 2 B, §8.2
/// GR3b] RULES.md D3360, D3362. Each statement that compares a `?` with ''
/// returns the rows its filter selects. A `?` compared with '' is CHARACTER VARYING of
/// the longest length, so 'b' is compared whole and `? = ''` is false of
/// it, and the `?` compared with the column takes the longest too. The
/// literals and the CAST give the same rows. Regression test (R-TEST-7).
/// The first two statements gave every row.
#[test]
fn the_statements_comparing_a_parameter_with_an_empty_string_return_their_rows() {
    let (_db, s) = organizations();
    let b = || text("b");
    let (none, types) = thrice(&s, "SELECT N FROM T WHERE ? = '' ORDER BY N", &[b()]);
    assert_eq!((none, types), (Vec::<String>::new(), vec![LONGEST]), "no row, and no type of length 0");
    let (two, types) = thrice(&s, "SELECT N FROM T WHERE ? = '' OR ORGANIZATION = ? ORDER BY N", &[b(), b()]);
    assert_eq!((two, types), (vec!["2".to_owned()], vec![LONGEST.clone(), LONGEST]));
    let literals = "SELECT N FROM T WHERE 'b' = '' OR ORGANIZATION = 'b' ORDER BY N";
    assert_eq!(crate::common::rows(&s, literals).unwrap(), ["2"]);
    assert_eq!(rows(&s, "SELECT N FROM T WHERE CAST(? AS VARCHAR(20)) = '' OR ORGANIZATION = ? ORDER BY N", &[b(), b()]), ["2"]);
    let all_rows = rows(&s, "SELECT N FROM T WHERE ? = '' OR ORGANIZATION = ? ORDER BY N", &[text(""), b()]);
    assert_eq!(all_rows, ["1", "2", "3"], "'' matches all, as the pattern means");
    assert_eq!(rows(&s, "SELECT N FROM T WHERE ? = '' ORDER BY N", &[text("   ")]), ["1", "2", "3"], "spaces pad");
}

/// Verifies: [ISO/IEC 9075-2:2023 §20.7 GR5a xxi, xxiii, xvi to xviii]
/// RULES.md D3360. `? = ''`, `'' = ?` and `? <> ''` keep the value 'b',
/// alone and in a simple CASE's operand, a searched CASE's condition and
/// its result, IN, BETWEEN, DISTINCT, COALESCE, NULLIF and GREATEST.
/// Regression test (R-TEST-7). Each took the type of '', CHARACTER(0), and
/// compared ''.
#[test]
fn a_parameter_compared_with_an_empty_string_keeps_its_value() {
    let (_db, s) = organizations();
    let b = || text("b");
    for (sql, expected) in [
        ("SELECT N FROM T WHERE ? = '' ORDER BY N", vec![]),
        ("SELECT N FROM T WHERE '' = ? ORDER BY N", vec![]),
        ("SELECT N FROM T WHERE ? <> '' AND N = 1", vec!["1"]),
        ("SELECT CASE ? WHEN '' THEN 'empty' ELSE 'given' END FROM T WHERE N = 1", vec!["given"]),
        ("SELECT CASE WHEN ? = '' THEN 'empty' ELSE 'given' END FROM T WHERE N = 1", vec!["given"]),
        ("SELECT CASE WHEN N = 1 THEN '' ELSE ? END FROM T WHERE N = 2", vec!["b"]),
        ("SELECT N FROM T WHERE ? IN ('', 'x') ORDER BY N", vec![]),
        ("SELECT N FROM T WHERE ? NOT IN ('', 'x') AND N = 3", vec!["3"]),
        ("SELECT N FROM T WHERE ORGANIZATION IN (?, '') ORDER BY N", vec!["2"]),
        ("SELECT N FROM T WHERE ? BETWEEN '' AND 'a' ORDER BY N", vec![]),
        ("SELECT N FROM T WHERE ? IS NOT DISTINCT FROM '' ORDER BY N", vec![]),
        ("SELECT N FROM T WHERE ? = ANY (SELECT '' FROM T) ORDER BY N", vec![]),
        ("SELECT COALESCE(NULLIF('', ''), ?) || '|' FROM T WHERE N = 1", vec!["b|"]),
        ("SELECT N FROM T WHERE NULLIF(?, '') IS NULL ORDER BY N", vec![]),
        ("SELECT GREATEST('', ?) FROM T WHERE N = 1", vec!["b"]),
    ] {
        let (got, types) = thrice(&s, sql, &[b()]);
        assert_eq!(got, expected, "{sql}");
        assert_eq!(types, [LONGEST], "{sql}");
    }
}

/// Verifies: [ISO/IEC 9075-2:2023 §20.7 GR5a xix 1 B, xxi, §7.3, §7.7]
/// RULES.md D3360. In a join's condition, of a join to a row of VALUES
/// beside '', and of a derived table of such VALUES, a `?` compared with ''
/// keeps its value, and one beside 'x' is not cut to its one character.
/// Regression test (R-TEST-7).
#[test]
fn a_parameter_in_a_join_keeps_its_value() {
    let (_db, s) = organizations();
    let b = || text("b");
    let joined = "SELECT T.N FROM T JOIN U ON T.ORGANIZATION = U.ORGANIZATION AND ? = '' ORDER BY T.N";
    assert_eq!(rows(&s, joined, &[b()]), Vec::<String>::new());
    let joined = "SELECT T.N FROM T JOIN U ON T.ORGANIZATION = U.ORGANIZATION AND ? <> '' ORDER BY T.N";
    assert_eq!(rows(&s, joined, &[b()]), ["2"]);
    let on_value = "SELECT T.N FROM T JOIN U ON T.ORGANIZATION = ? AND U.ORGANIZATION = T.ORGANIZATION ORDER BY T.N";
    assert_eq!(rows(&s, on_value, &[b()]), ["2"]);
    let (values, types) = thrice(&s, "SELECT T.N FROM T JOIN (VALUES (''), (?)) AS V (X) ON T.ORGANIZATION = V.X ORDER BY T.N", &[b()]);
    assert_eq!((values, types), (vec!["2".to_owned()], vec![LONGEST]), "the rows' type, widened");
    let (values, types) = thrice(&s, "SELECT T.N FROM T JOIN (VALUES ('x'), (?)) AS V (X) ON T.ORGANIZATION = V.X", &[text("bz")]);
    assert_eq!((values, types), (vec![], vec![LONGEST]), "'bz' is not cut to 'b'");
}

/// Verifies: [ISO/IEC 9075-2:2023 §20.7 GR5a xxi, §8.2 GR3b, GR5c]
/// RULES.md D3360. A `?` compared with a literal or a column shorter than
/// its value is compared whole, not cut to the other's length: 'abc' is
/// not 'ab', and a value 'b' followed by more than VARCHAR(20) holds is not
/// 'b'. Beside a binary string, X'' and a BINARY column among them, it is
/// BINARY VARYING of the longest length, unpadded, as a binary literal is.
/// Regression test (R-TEST-7). Each value was cut to the other's length,
/// with a warning, and found equal.
#[test]
fn a_parameter_longer_than_the_other_operand_is_compared_whole() {
    let (_db, s) = organizations();
    assert_eq!(rows(&s, "SELECT N FROM T WHERE ? = 'ab' ORDER BY N", &[text("abc")]), Vec::<String>::new());
    assert_eq!(rows(&s, "SELECT N FROM T WHERE ? = 'ab' AND N = 1", &[text("ab ")]), ["1"], "spaces pad");
    let long = format!("b{}x", " ".repeat(20));
    assert_eq!(rows(&s, "SELECT N FROM T WHERE ORGANIZATION = ? ORDER BY N", &[text(&long)]), Vec::<String>::new());
    assert_eq!(rows(&s, "SELECT N FROM T WHERE ORGANIZATION = ? ORDER BY N", &[text("b    ")]), ["2"]);
    let octets = |b: &[u8]| Value::Binary(Binary::new(b.to_vec()));
    let varbinary = DataType::VarBinary { length: MAX_BINARY_LENGTH };
    let (got, types) = thrice(&s, "SELECT ORGANIZATION FROM U WHERE B = ?", &[octets(&[1, 2, 3, 4, 5])]);
    assert_eq!((got, types), (vec![], vec![varbinary.clone()]), "five octets are not cut to four");
    let (got, types) = thrice(&s, "SELECT ORGANIZATION FROM U WHERE ? = X''", &[octets(&[1])]);
    assert_eq!((got, types), (vec![], vec![varbinary.clone()]), "X'' gives no BINARY(0)");
    let (got, types) = thrice(&s, "SELECT ORGANIZATION FROM U WHERE F = ?", &[octets(&[1, 0, 2])]);
    assert_eq!((got, types), (vec![], vec![varbinary]), "three octets are not cut to two");
    assert_eq!(rows(&s, "SELECT ORGANIZATION FROM U WHERE F = ?", &[octets(&[1, 0])]), ["b"]);
    assert_eq!(rows(&s, "SELECT ORGANIZATION FROM U WHERE F = ?", &[octets(&[1])]), Vec::<String>::new(), "as X'01' is not");
}

/// Verifies: [ISO/IEC 9075-2:2023 §20.7 GR5a xv, xix 1 A, xxvi, §20.11
/// GR6c ii 2 B, §6.13 GR12d ii] RULES.md D391, D3361. A `?` assigned to a
/// column by UPDATE, or the operand of a CAST, takes that type, not the
/// longest, and a longer value is cast to it, cut with the warning 01004,
/// executed again from its kept plan too. Only the compared `?` widens.
#[test]
fn a_parameter_assigned_keeps_its_sites_type() {
    let (_db, s) = organizations();
    s.run("CREATE TABLE V (K INTEGER, S VARCHAR(5))").unwrap();
    s.run("INSERT INTO V VALUES (9, 'x')").unwrap();
    for (sql, t) in [("UPDATE V SET S = ? WHERE K = 9", 5), ("UPDATE V SET S = CAST(? AS VARCHAR(2)) WHERE K = 9", 2)] {
        let p = s.prepare(sql).unwrap();
        let types: Vec<DataType> = p.inputs().iter().map(|t| t.clone().data_type()).collect();
        assert_eq!(types, [DataType::varying(t)], "{sql}");
        for _ in 0..2 {
            assert_eq!(s.execute_prepared(&p, &[text("uvwxyz")]).unwrap(), Completion::Warning(SqlState::STRING_TRUNCATED), "{sql}");
        }
    }
    assert_eq!(crate::common::rows(&s, "SELECT S FROM V").unwrap(), ["uv"]);
}

/// Verifies: [ISO/IEC 9075-2:2023 §20.11 GR6c ii 2 A, IL006] RULES.md
/// D3365. A `?` compared with a column of the longest length, given a
/// value one character longer whose first 32767 characters are the
/// column's, is refused with 07006, executed again from its kept plan too,
/// and never cut to the longest length to equal the column. A value of the
/// longest length finds its row with no warning. Regression test
/// (R-TEST-7). The value was cut with 01004 and found the row.
#[test]
fn a_parameter_past_the_longest_string_is_refused_not_cut() {
    let (_db, s) = organizations();
    let longest = usize::try_from(MAX_CHARACTER_LENGTH).unwrap_or(usize::MAX);
    s.run("CREATE TABLE L (K INTEGER, S VARCHAR(32767))").unwrap();
    let add = s.prepare("INSERT INTO L VALUES (1, ?)").unwrap();
    assert_eq!(s.execute_prepared(&add, &[text(&"a".repeat(longest))]).unwrap(), Completion::Success);
    let (got, types) = thrice(&s, "SELECT K FROM L WHERE S = ?", &[text(&"a".repeat(longest))]);
    assert_eq!((got, types), (vec!["1".to_owned()], vec![LONGEST]));
    let p = s.prepare("SELECT K FROM L WHERE S = ?").unwrap();
    for run in 0..3 {
        let past = s.open_prepared(&p, &[text(&format!("{}b", "a".repeat(longest)))]).map(|_| ()).unwrap_err();
        assert_eq!(past.sqlstate(), SqlState::RESTRICTED_DATA_TYPE, "execution {run}");
    }
}

/// Verifies: [ISO/IEC 9075-2:2023 §20.6, §20.9, §20.11 GR6c ii 2 B, §20.7
/// GR5a xxi] RULES.md D3360. Prepared and executed directly, by PREPARE
/// and EXECUTE USING a program's parameters, `? = '' OR ORGANIZATION = ?`
/// gives one row, and its `?` compared with '' keeps the value 'b'. Regression
/// test (R-TEST-7).
#[test]
fn prepare_and_execute_using_keep_the_value() {
    let (_db, s) = organizations();
    let mut p = Params::new().declare("TEXT", DataType::varying(200), Value::Null).declare("V", DataType::varying(30), text("b")).declare(
        "C",
        DataType::Exact { precision: 9, scale: 0, spelled: turborel::value::Spelled::Numeric },
        Value::Null,
    );
    p.set("TEXT", text("SELECT COUNT(*) FROM T WHERE ? = '' OR ORGANIZATION = ?"));
    s.execute("PREPARE COUNTED FROM TEXT", &mut p).unwrap();
    for _ in 0..2 {
        s.execute("EXECUTE COUNTED INTO C USING V, V", &mut p).unwrap();
        assert_eq!(p.value("C").to_string(), "1");
    }
}
