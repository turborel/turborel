//! [ISO/IEC 9075-2:2023 §6.13 GR8] Text read as an exact number (RULES.md
//! D970, D1470). An exact literal's text is read exactly, or refused, with
//! 22003 if no exact type of Turborel's holds it and 22018 if it is no
//! literal. Text of more whole digits than the maximum precision is never
//! read through the approximate number nearest, which may fit. The same
//! holds of a CAST, of a dynamic parameter's value cast to its type and
//! assigned, and of a load's cells.

use std::sync::Arc;

use turborel::db::{Database, Session};
use turborel::params::Load;
use turborel::storage::lanes::{Lane, Lanes};
use turborel::value::{CharString, MAX_EXACT_PRECISION, Value};

use crate::common::{refused, rows};

/// A session of a new database's schema A, with ONE of one row and N, a
/// column of each precision the edges are tried at.
fn session() -> Session {
    let db = Database::new();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION A CREATE TABLE ONE (K INTEGER) \
         CREATE TABLE N (P1 NUMERIC(1,0), P18 NUMERIC(18,0), P19 NUMERIC(19,0), P38 NUMERIC(38,0), S38 NUMERIC(38,2))",
    )
    .unwrap();
    let a = db.session("A");
    a.run("INSERT INTO ONE VALUES (1)").unwrap();
    a
}

/// `n` digits `d`.
fn digits(d: char, n: u32) -> String {
    std::iter::repeat_n(d, usize::try_from(n).unwrap()).collect()
}

/// One and `n` zeros, the least number of `n + 1` digits.
fn ten_to(n: u32) -> String {
    format!("1{}", digits('0', n))
}

/// What CAST of the text `text` to `to` gives: its value, or the
/// SQLSTATE it raises.
fn cast(a: &Session, text: &str, to: &str) -> String {
    let sql = format!("SELECT CAST('{text}' AS {to}) FROM ONE");
    match rows(a, &sql) {
        Ok(got) => got.join(";"),
        Err(_) => refused(a, &sql).1,
    }
}

/// The edges at precision `p`, scale 0: the most of `p` digits fits, one
/// more is out of range, either sign, and leading zeros count for none.
fn edges(p: u32) -> Vec<(String, String)> {
    let most = digits('9', p);
    vec![
        (most.clone(), most.clone()),
        (format!("-{most}"), format!("-{most}")),
        (format!("+{most}"), most.clone()),
        (format!("  {}{most} ", digits('0', 50)), most.clone()),
        (ten_to(p), "22003".to_owned()),
        (format!("-{}", ten_to(p)), "22003".to_owned()),
        (format!("{most}.9"), most.clone()),
        (format!("-{most}.9"), format!("-{most}")),
    ]
}

/// Verifies: [ISO/IEC 9075-2:2023 §6.13 GR8b ii, GR8a] RULES.md D970,
/// D1470. Text cast to NUMERIC(p,0) at precisions 1, 18, 19 and 38, the
/// maximum, is read exactly. The most of p digits fits, of either sign,
/// its leading zeros and spaces passed over and its fraction truncated;
/// one of p + 1 digits is SQLSTATE 22003. Text that is no literal is 22018
/// [GR8b i].
///
/// Regression test (R-TEST-7). It fails without the fix, where 39 digits
/// were read through the nearest double: the cast of a one and 38 zeros,
/// concatenated, to NUMERIC(38,0) gave 99999999999999997748809823456034029568.
#[test]
fn text_is_read_exactly_at_each_precision() {
    let a = session();
    assert_eq!(MAX_EXACT_PRECISION, 38);
    for p in [1, 18, 19, MAX_EXACT_PRECISION] {
        for (text, want) in edges(p) {
            assert_eq!(cast(&a, &text, &format!("NUMERIC({p},0)")), want, "{text} at {p}");
        }
    }
    let sql = format!("SELECT CAST('1' || '{}' AS NUMERIC(38,0)) FROM ONE", digits('0', 38));
    assert_eq!(refused(&a, &sql), (-301, "22003".to_owned(), Some("ISO/IEC 9075-2:2023 §6.13 GR8b ii, GR8a ii".to_owned())));
    for beyond in [ten_to(39), digits('9', 39), format!("-{}", digits('9', 100)), format!("{}.5", ten_to(38))] {
        assert_eq!(cast(&a, &beyond, "NUMERIC(38,0)"), "22003", "{beyond}");
        assert_eq!(cast(&a, &beyond, "DECIMAL(38,2)"), "22003", "{beyond}");
        assert_eq!(cast(&a, &beyond, "BIGINT"), "22003", "{beyond}");
    }
    for bad in ["1 0", "1,0", "--1", "0x10", "1e", "", "1_"] {
        assert_eq!(cast(&a, bad, "NUMERIC(38,0)"), "22018", "{bad}");
    }
}

/// Verifies: [ISO/IEC 9075-2:2023 §6.13 GR8b ii, GR8a] RULES.md D1470.
/// Text with a scale keeps it exactly, at 38 digits too, and a fraction
/// past the scale is truncated. 36 whole digits are the most NUMERIC(38,2)
/// holds. An approximate literal's text is the approximate number of its
/// value [§5.3 GR8], cast to the exact type as an approximate number is,
/// so 1E38 is the double nearest it and 1E39 is out of range.
#[test]
fn scale_and_exponent_forms_are_read_as_written() {
    let a = session();
    let whole = digits('9', 36);
    assert_eq!(cast(&a, &format!("{whole}.99"), "NUMERIC(38,2)"), format!("{whole}.99"));
    assert_eq!(cast(&a, &format!("-{whole}.999"), "NUMERIC(38,2)"), format!("-{whole}.99"));
    assert_eq!(cast(&a, &format!("{}.5", ten_to(36)), "NUMERIC(38,2)"), "22003");
    assert_eq!(cast(&a, &format!("0.{}", digits('1', 38)), "NUMERIC(38,38)"), format!("0.{}", digits('1', 38)));
    assert_eq!(cast(&a, "-0.5", "NUMERIC(1,1)"), "-0.5");
    assert_eq!(cast(&a, "1_000.25", "NUMERIC(6,2)"), "1000.25");
    assert_eq!(cast(&a, "12.5E1", "NUMERIC(3,0)"), "125");
    assert_eq!(cast(&a, "-9E0", "NUMERIC(1,0)"), "-9");
    assert_eq!(cast(&a, "1E1", "NUMERIC(1,0)"), "22003");
    assert_eq!(cast(&a, "1E38", "NUMERIC(38,0)"), "99999999999999997748809823456034029568");
    assert_eq!(cast(&a, "1E39", "NUMERIC(38,0)"), "22003");
    assert_eq!(cast(&a, "-1E39", "NUMERIC(38,0)"), "22003");
}

/// The texts of a load or an execution's parameters, one row of one each.
fn texts(cells: &[&str]) -> Vec<Value> {
    cells.iter().map(|c| Value::Char(CharString::from(*c))).collect()
}

/// Verifies: [ISO/IEC 9075-2:2023 §6.13 GR8b ii, §17.9 GR5f] RULES.md
/// D1470. A dynamic parameter's text is cast to the column's type it takes
/// and assigned, exactly. The most a column holds is stored, and one digit
/// more is SQLSTATE 22003, of 39 digits too, as an execution and as a load
/// given rows of text or by column.
#[test]
fn parameters_and_loads_read_text_exactly() {
    let a = session();
    let insert = a.prepare("INSERT INTO N VALUES (?, ?, ?, ?, ?)").unwrap();
    let most = [digits('9', 1), digits('9', 18), digits('9', 19), digits('9', 38), format!("{}.99", digits('9', 36))];
    let most: Vec<&str> = most.iter().map(String::as_str).collect();
    a.execute_prepared(&insert, &texts(&most)).unwrap();
    assert_eq!(rows(&a, "SELECT * FROM N").unwrap(), [most.join(",")]);
    let over = [ten_to(1), ten_to(18), ten_to(19), ten_to(38), format!("{}.5", ten_to(36))];
    for (n, text) in over.iter().enumerate() {
        let mut cells = most.clone();
        cells[n] = text;
        let failed = a.execute_prepared(&insert, &texts(&cells)).unwrap_err();
        assert_eq!(failed.sqlstate().as_str(), "22003", "{text}");
        let loaded = a.execute_prepared_rows(&insert, &[texts(&cells)], Load::Going).unwrap_err();
        assert_eq!(loaded.sqlstate().as_str(), "22003", "{text} loaded");
        let lanes = a.execute_prepared_lanes(&insert, Arc::new(lanes_of(&cells)), Load::Going).unwrap_err();
        assert_eq!(lanes.sqlstate().as_str(), "22003", "{text} loaded by column");
    }
    assert_eq!(rows(&a, "SELECT COUNT(*) FROM N").unwrap(), ["1"]);
}

/// One row by column, a lane of one cell for each of `cells`.
fn lanes_of(cells: &[&str]) -> Lanes {
    let lane = |c: &&str| Lane { nulls: vec![0], bytes: c.as_bytes().to_vec(), ends: vec![u32::try_from(c.len()).unwrap()] };
    Lanes { rows: 1, columns: cells.iter().map(lane).collect() }
}
