//! Warnings an expression raises as a statement runs [ISO/IEC 9075:1992
//! §3.3.4.1]. A CAST that cuts a string [§6.10; ISO/IEC 9075-2:2023
//! §6.13], a set function that eliminates a null [§6.5 GR1b]; the statement's
//! completion, read as its rows are read by batches and row by row, in
//! the diagnostics area [§18.1] too.

use turborel::db::{Completion, Database, Session};
use turborel::error::SqlState;
use turborel::params::Params;
use turborel::value::{DataType, Spelled, Value};

use crate::common::{exec, rows};

/// Schema A holds W, of every kind of column a batch holds, its second row all
/// nulls.
fn warned_db() -> Database {
    let db = Database::new();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION A
           CREATE TABLE W (K INTEGER, F FLOAT, N VARCHAR(4), C CHAR(3), B BINARY(2))
           CREATE TABLE CK (N VARCHAR(4) CHECK (CAST(N AS CHAR(1)) = 'A'))",
    )
    .unwrap();
    let a = db.session("A");
    a.run("INSERT INTO W VALUES (1, 1.5E0, 'AB', 'XY', X'0A0B'), (NULL, NULL, NULL, NULL, NULL), (3, 2.5E0, 'A', 'Z', X'0001')").unwrap();
    a.commit().unwrap();
    db
}

/// The warning the query `sql` completed with, its rows all read, if any.
fn warning(s: &Session, sql: &str) -> Option<SqlState> {
    rows(s, sql).unwrap_or_else(|e| panic!("{sql}: {e:?}"));
    s.warning()
}

/// `warning`, read row by row (EXECUTOR.BATCHES OFF), then by batches
/// where it can be, which leaves its condition in the diagnostics area,
/// the two the same or the query named.
fn both_ways(s: &Session, sql: &str) -> Option<SqlState> {
    exec(s, "SET EXECUTOR.BATCHES = 'OFF'").unwrap();
    let row_by_row = warning(s, sql);
    exec(s, "SET EXECUTOR.BATCHES = 'ON'").unwrap();
    let batched = warning(s, sql);
    assert_eq!(batched, row_by_row, "{sql}");
    batched
}

/// The SQLSTATE GET DIAGNOSTICS gives of the last statement's condition.
fn returned(s: &Session) -> String {
    let mut p = Params::new().declare("S", DataType::character(5), Value::Null);
    s.execute("GET DIAGNOSTICS EXCEPTION 1 S = RETURNED_SQLSTATE", &mut p).unwrap();
    p.value("S").to_string()
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §6.10 GR5c ii, GR6c ii,
/// §3.3.4.1] a CAST that cuts a character string to CHARACTER or CHARACTER
/// VARYING completes with the warning string data, right truncation, 01004,
/// if a character cut is not a space. It does so of a query, read by
/// batches and row by row, of a constant too, which is not folded away; of
/// SELECT ... INTO and INSERT, and of a CHECK constraint the INSERT checks;
/// GET DIAGNOSTICS gives it, and the next statement clears it.
#[test]
fn a_cast_that_cuts_a_character_string_warns_6_10() {
    let db = warned_db();
    let a = db.session("A");
    assert_eq!(both_ways(&a, "SELECT CAST(N AS VARCHAR(1)) FROM W"), SqlState::parse("01004"), "'AB' cut");
    assert_eq!(returned(&a), "01004");
    assert_eq!(both_ways(&a, "SELECT CAST(C AS CHAR(1)) FROM W"), SqlState::parse("01004"), "'XY ' cut");
    assert_eq!(both_ways(&a, "SELECT CAST(N AS CHAR(2)), CAST(C AS VARCHAR(2)) FROM W"), None, "only spaces cut");
    assert_eq!(returned(&a), "00000");
    assert_eq!(both_ways(&a, "SELECT CAST('ABC' AS CHAR(2)) FROM W"), SqlState::parse("01004"), "a constant");
    assert_eq!(both_ways(&a, "SELECT CAST('A  ' AS VARCHAR(1)), CAST('A' AS CHAR(3)) FROM W"), None, "spaces cut, or padded");
    let mut p = Params::new().declare("X", DataType::character(1), Value::Null);
    let done = a.execute("SELECT CAST(N AS VARCHAR(1)) INTO X FROM W WHERE K = 1", &mut p).unwrap();
    assert_eq!((done, p.value("X").to_string()), (Completion::Warning(SqlState::STRING_TRUNCATED), "A".to_owned()));
    assert_eq!(exec(&a, "INSERT INTO W (K, C) VALUES (9, CAST('LONG' AS CHAR(3)))"), Ok(Completion::Warning(SqlState::STRING_TRUNCATED)));
    assert_eq!(rows(&a, "SELECT C FROM W WHERE K = 9").unwrap(), ["LON"]);
    assert_eq!(exec(&a, "DELETE FROM W WHERE K = 9"), Ok(Completion::Success), "cleared");
    let check = Completion::Warning(SqlState::STRING_TRUNCATED);
    assert_eq!(exec(&a, "INSERT INTO CK VALUES ('AB')"), Ok(check), "a CHECK's CAST");
    assert_eq!(exec(&a, "INSERT INTO CK VALUES ('A ')"), Ok(Completion::Success));
    a.rollback().unwrap();
}

/// Verifies: [EXTENSION] [ISO/IEC 9075-2:2023 §6.13 GR13, §4.4.1] a CAST
/// to BINARY or BINARY VARYING that cuts octets completes with the warning
/// string data, right truncation, 01004; one that pads BINARY with X'00'
/// octets raises none, as SQL:2023 has no implicit zero-bit padding.
#[test]
fn a_cast_that_cuts_a_binary_string_warns_6_13() {
    let db = warned_db();
    let a = db.session("A");
    assert_eq!(both_ways(&a, "SELECT CAST(B AS BINARY(1)) FROM W"), SqlState::parse("01004"), "GR13a ii");
    assert_eq!(both_ways(&a, "SELECT CAST(B AS VARBINARY(1)) FROM W"), SqlState::parse("01004"), "GR13b ii");
    assert_eq!(both_ways(&a, "SELECT CAST(B AS BINARY(3)), CAST(B AS VARBINARY(3)), CAST(B AS BINARY(2)) FROM W"), None, "GR13a iii");
    assert_eq!(returned(&a), "00000");
    a.rollback().unwrap();
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §6.5 GR1b, §3.3.4.1] a set
/// function whose argument takes out a null completes with the warning
/// null value eliminated in set function, 01003, read by batches and row
/// by row. It does so of a column of each kind a batch holds, of an expression of
/// integers, of approximate numbers, of a constant and of one evaluated a
/// row at a time; grouped or not, DISTINCT or not, in a subquery too.
/// COUNT(*) eliminates none, nor does a set function of no null.
#[test]
fn a_set_function_that_eliminates_a_null_warns_6_5() {
    let db = warned_db();
    let a = db.session("A");
    let columns = ["SUM(K)", "AVG(F)", "MAX(N)", "MIN(C)", "COUNT(B)", "SUM(K + 1)", "SUM(F * 2)", "MAX(CAST(N AS VARCHAR(4)))"];
    for f in columns.iter().chain(&["COUNT(DISTINCT K)"]) {
        assert_eq!(both_ways(&a, &format!("SELECT {f} FROM W")), SqlState::parse("01003"), "{f}");
        assert_eq!(both_ways(&a, &format!("SELECT {f} FROM W WHERE K IS NOT NULL")), None, "{f}: no null");
        assert_eq!(both_ways(&a, &format!("SELECT {f} FROM W WHERE K > 0 OR K IS NULL")), SqlState::parse("01003"), "{f}: of rows kept");
        assert_eq!(both_ways(&a, &format!("SELECT K, {f} FROM W GROUP BY K")), SqlState::parse("01003"), "{f}: grouped");
        assert_eq!(both_ways(&a, &format!("SELECT K, {f} FROM W WHERE K IS NOT NULL GROUP BY K")), None, "{f}: grouped, no null");
    }
    for f in ["COUNT(CAST(NULL AS INTEGER))", "K, COUNT(CAST(NULL AS INTEGER))"] {
        let grouped = if f.starts_with('K') { " GROUP BY K" } else { "" };
        assert_eq!(both_ways(&a, &format!("SELECT {f} FROM W{grouped}")), SqlState::parse("01003"), "a null constant: {f}");
        assert_eq!(both_ways(&a, &format!("SELECT {f} FROM W WHERE K > 9{grouped}")), None, "of no row: {f}");
    }
    assert_eq!(both_ways(&a, "SELECT COUNT(*) FROM W"), None, "GR1a");
    assert_eq!(returned(&a), "00000");
    assert_eq!(both_ways(&a, "SELECT K FROM W WHERE K < (SELECT SUM(K) FROM W)"), SqlState::parse("01003"), "in a subquery");
    assert_eq!(returned(&a), "01003");
    let mut p = Params::new().declare("X", DataType::Exact { precision: 9, scale: 0, spelled: Spelled::Numeric }, Value::Null);
    let done = a.execute("SELECT COUNT(K) INTO X FROM W", &mut p).map_err(|e| e.code);
    assert_eq!((done, p.value("X").to_string()), (Ok(Completion::Warning(SqlState::NULL_VALUE_ELIMINATED)), "2".to_owned()));
    a.rollback().unwrap();
}

/// Verifies: [ISO/IEC 9075-2:2023 §20.11 GR6c ii 2 B, §20.7 GR5a xxi,
/// ISO/IEC 9075:1992 §3.3.4.1] RULES.md D3360, D15. A cursor of a prepared
/// query whose `?` is compared with a VARCHAR(4) column, whether or not
/// the query orders its rows, read row by row and by batches, executed
/// again from its kept plan too, compares a longer value whole, so finds
/// no row and raises no warning; a value that fits finds its row.
/// Regression test (R-TEST-7). The value was cut to the column's length,
/// with 01004, and found the row it began.
#[test]
fn a_cursor_compared_with_a_longer_parameter_finds_no_row_with_or_without_order_by() {
    let db = warned_db();
    let s = db.session("A");
    for batches in ["OFF", "ON"] {
        exec(&s, &format!("SET EXECUTOR.BATCHES = '{batches}'")).unwrap();
        for sql in ["SELECT K FROM W WHERE N = ?", "SELECT K FROM W WHERE N = ? ORDER BY K"] {
            let p = s.prepare(sql).unwrap();
            for given in ["ABCDEF", "ABCDEF", "AB"] {
                let mut cursor = s.open_prepared(&p, &[Value::Char(given.into())]).unwrap();
                let mut keys = Vec::new();
                while let Some(row) = cursor.fetch().unwrap() {
                    keys.push(row[0].to_string());
                }
                assert_eq!((keys.len(), s.warning()), (usize::from(given == "AB"), None), "{batches} {sql} {given}");
            }
        }
    }
}

/// Verifies: [ISO/IEC 9075-14:2006 draft §9.11 GR3] [ISO/IEC 9075:1992
/// §3.3.4.1] RULES.md D15. A cursor whose rows hold an expression that
/// warns each time it is evaluated, XMLMAP of a table with a column it
/// cannot map, completes with the warning 01010 whether or not the query
/// orders its rows, read row by row and by batches. Without ORDER BY the
/// cursor reads its rows at OPEN, as such an expression counts as raising,
/// so the warning is not lost after the completion is taken.
#[test]
fn a_cursor_of_an_expression_that_warns_tells_its_warning() {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER, X XML) CREATE TABLE U (K INTEGER)").unwrap();
    let s = db.session("A");
    s.run("INSERT INTO U VALUES (1), (2)").unwrap();
    s.commit().unwrap();
    for batches in ["OFF", "ON"] {
        exec(&s, &format!("SET EXECUTOR.BATCHES = '{batches}'")).unwrap();
        for sql in ["SELECT K, XMLMAP(TABLE T) FROM U", "SELECT K, XMLMAP(TABLE T) FROM U ORDER BY K"] {
            let mut cursor = s.open_cursor(sql).unwrap();
            let mut read = 0_usize;
            while let Some(_row) = cursor.fetch().unwrap() {
                read = read.saturating_add(1);
            }
            assert_eq!((read, s.warning()), (2, Some(SqlState::COLUMN_CANNOT_BE_MAPPED)), "{batches} {sql}");
        }
    }
}
