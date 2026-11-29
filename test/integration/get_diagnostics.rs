//! The diagnostics area [ISO/IEC 9075:1992 §4.19] and GET DIAGNOSTICS
//! [§18.1]. The tests cover what each statement leaves there, its
//! condition's items, and what GET DIAGNOSTICS refuses.

use turborel::db::{Completion, Database, Session};
use turborel::error::{Code, SqlState};
use turborel::params::Params;
use turborel::value::Spelled;
use turborel::value::{DataType, Decimal, Value};

/// Schema A. T is keyed by K, which CHECK POSITIVE keeps above 0. V holds
/// the rows of T below 10, WITH CHECK OPTION. C has a K that references
/// T's. T holds 1, 2 and 3, and C holds 1. P may read, insert into and
/// delete from T.
fn diagnosed() -> Database {
    let db = Database::new();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION A
           CREATE TABLE T (K INTEGER NOT NULL UNIQUE, N CHAR(2), CONSTRAINT POSITIVE CHECK (K > 0))
           CREATE VIEW V AS SELECT K, N FROM T WHERE K < 10 WITH CHECK OPTION
           CREATE TABLE C (K INTEGER REFERENCES T (K))
           GRANT SELECT, INSERT, DELETE ON T TO P",
    )
    .unwrap();
    let a = db.session("A");
    a.run("INSERT INTO T VALUES (1, 'A'), (2, 'B'), (3, 'C')").unwrap();
    a.run("INSERT INTO C VALUES (1)").unwrap();
    a.commit().unwrap();
    db
}

/// The host targets. NUM is exact, TXT is CHARACTER(128), and J is the
/// condition number 1.
fn targets() -> Params {
    let exact = DataType::Exact { precision: 9, scale: 0, spelled: Spelled::Numeric };
    Params::new().declare("NUM", exact.clone(), Value::Null).declare("TXT", DataType::character(128), Value::Null).declare(
        "J",
        exact,
        Value::Exact(Decimal::new(1, 0)),
    )
}

/// The item `item` of the statement information, as text, its padding
/// trimmed.
fn statement(s: &Session, item: &str) -> String {
    let mut p = targets();
    let target = if ["NUMBER", "ROW_COUNT"].contains(&item) { "NUM" } else { "TXT" };
    s.execute(&format!("GET DIAGNOSTICS {target} = {item}"), &mut p).unwrap();
    p.value(target).to_string().trim_end().to_owned()
}

/// The item `item` of condition 1, as text, its padding trimmed.
fn condition(s: &Session, item: &str) -> String {
    let mut p = targets();
    let numeric = ["CONDITION_NUMBER", "MESSAGE_LENGTH", "MESSAGE_OCTET_LENGTH"].contains(&item);
    let target = if numeric { "NUM" } else { "TXT" };
    s.execute(&format!("GET DIAGNOSTICS EXCEPTION J {target} = {item}"), &mut p).unwrap();
    p.value(target).to_string().trim_end().to_owned()
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §4.19, §18.1 GR1] before any
/// statement the area holds no condition. After each it holds one, and
/// MORE is N. COMMAND_FUNCTION names the statement (Table 22), and is empty
/// for one that is not SQL. DYNAMIC_FUNCTION names the prepared statement
/// an EXECUTE ran. ROW_COUNT is the number of rows an INSERT, a searched
/// UPDATE or a DELETE changed, all of the table with no WHERE, and 0 for
/// none. GET DIAGNOSTICS changes nothing of the area.
#[test]
fn statement_information_18_1() {
    let db = diagnosed();
    let a = db.session("A");
    assert_eq!(statement(&a, "NUMBER"), "0", "nothing yet");
    a.run("INSERT INTO T VALUES (4, 'D'), (5, 'E')").unwrap();
    assert_eq!((statement(&a, "NUMBER"), statement(&a, "MORE")), ("1".into(), "N".into()));
    assert_eq!((statement(&a, "COMMAND_FUNCTION"), statement(&a, "ROW_COUNT")), ("INSERT".into(), "2".into()), "again: unchanged");
    assert_eq!(statement(&a, "DYNAMIC_FUNCTION"), "");
    a.run("UPDATE T SET N = 'Z' WHERE K > 3").unwrap();
    assert_eq!((statement(&a, "COMMAND_FUNCTION"), statement(&a, "ROW_COUNT")), ("UPDATE WHERE".into(), "2".into()));
    a.run("UPDATE T SET N = 'Z' WHERE K > 9").unwrap();
    assert_eq!((statement(&a, "ROW_COUNT"), condition(&a, "RETURNED_SQLSTATE")), ("0".into(), "02000".into()), "no data");
    a.run("DELETE FROM C").unwrap();
    assert_eq!((statement(&a, "COMMAND_FUNCTION"), statement(&a, "ROW_COUNT")), ("DELETE WHERE".into(), "1".into()));
    a.run("DROP VIEW V CASCADE").unwrap();
    assert_eq!(statement(&a, "COMMAND_FUNCTION"), "DROP VIEW");
    a.commit().unwrap();
    assert_eq!(statement(&a, "COMMAND_FUNCTION"), "COMMIT WORK", "through the Rust API too");
    drop(a.open_cursor("SELECT K FROM T").unwrap());
    assert_eq!(statement(&a, "COMMAND_FUNCTION"), "SELECT");
    let insert = a.prepare("INSERT INTO T VALUES (?, 'F')").unwrap();
    a.execute_prepared(&insert, &[Value::Exact(Decimal::new(6, 0))]).unwrap();
    assert_eq!((statement(&a, "COMMAND_FUNCTION"), statement(&a, "DYNAMIC_FUNCTION")), ("EXECUTE".into(), "INSERT".into()));
    assert!(a.run("NOT A STATEMENT").is_err());
    assert_eq!((statement(&a, "COMMAND_FUNCTION"), condition(&a, "RETURNED_SQLSTATE")), (String::new(), "42000".into()));
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §4.18, §18.1 GR2, GR3a–GR3d,
/// GR3k–GR3o] successful completion is a condition, of SQLSTATE 00000 and
/// no message. An exception gives its SQLSTATE, its message and its
/// lengths. The standard's classes are of ISO 9075, and this
/// implementation's of TURBOREL. A session's server and connection are the
/// default ones it effectively connected to.
#[test]
fn condition_information_18_1() {
    let db = diagnosed();
    let a = db.session("A");
    a.run("INSERT INTO T VALUES (7, 'G')").unwrap();
    assert_eq!(condition(&a, "CONDITION_NUMBER"), "1");
    assert_eq!(condition(&a, "RETURNED_SQLSTATE"), "00000");
    assert_eq!((condition(&a, "CLASS_ORIGIN"), condition(&a, "SUBCLASS_ORIGIN")), ("ISO 9075".into(), "ISO 9075".into()));
    assert_eq!((condition(&a, "MESSAGE_TEXT"), condition(&a, "MESSAGE_LENGTH")), (String::new(), "0".into()));
    assert_eq!((condition(&a, "SERVER_NAME"), condition(&a, "CONNECTION_NAME")), ("DEFAULT".into(), "DEFAULT".into()));
    let failed = a.run("INSERT INTO T VALUES (8, 'Ü'), (8, 'H')").unwrap_err();
    assert_eq!(condition(&a, "RETURNED_SQLSTATE"), "23000");
    let message = failed.described();
    assert_eq!(condition(&a, "MESSAGE_TEXT"), message);
    assert_eq!(condition(&a, "MESSAGE_LENGTH"), message.chars().count().to_string());
    assert_eq!(condition(&a, "MESSAGE_OCTET_LENGTH"), message.len().to_string());
    a.commit().unwrap();
    let other = db.session("A");
    other.run("DELETE FROM T WHERE K = 7").unwrap();
    assert_eq!(a.run("DELETE FROM T WHERE K = 7").err().map(|e| e.code), Some(Code::Conflict));
    assert_eq!((condition(&a, "RETURNED_SQLSTATE"), condition(&a, "CLASS_ORIGIN")), ("TB911".into(), "TURBOREL".into()));
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §18.1 GR3f–GR3j] a constraint
/// broken is named, with its catalog and schema, and its table. A view
/// whose CHECK OPTION a row breaks, and a cursor in an invalid state, are
/// named. A table of an access rule violation is named. Outside that
/// class, a table the identifier holds no privilege on is not named, nor
/// is its constraint.
#[test]
fn what_a_condition_names_18_1() {
    let db = diagnosed();
    let a = db.session("A");
    assert!(a.run("INSERT INTO T VALUES (-1, 'X')").is_err());
    let names = ["CONSTRAINT_CATALOG", "CONSTRAINT_SCHEMA", "CONSTRAINT_NAME", "CATALOG_NAME", "SCHEMA_NAME", "TABLE_NAME"];
    let given = |s: &Session| names.map(|item| condition(s, item));
    assert_eq!(given(&a), ["TURBOREL", "A", "POSITIVE", "TURBOREL", "A", "T"]);
    assert!(a.run("INSERT INTO V VALUES (11, 'K')").is_err());
    assert_eq!((condition(&a, "RETURNED_SQLSTATE"), condition(&a, "TABLE_NAME")), ("44000".into(), "V".into()));
    a.declare_cursor("DECLARE CR CURSOR FOR SELECT K FROM T").unwrap();
    let mut p = targets();
    assert!(a.execute("FETCH CR INTO NUM", &mut p).is_err());
    assert_eq!((condition(&a, "RETURNED_SQLSTATE"), condition(&a, "CURSOR_NAME")), ("24000".into(), "CR".into()));
    let p = db.session("P");
    assert!(p.run("DELETE FROM A.C").is_err());
    assert_eq!((condition(&p, "RETURNED_SQLSTATE"), condition(&p, "TABLE_NAME")), ("42000".into(), "C".into()), "access rule");
    let refused = p.run("DELETE FROM A.T WHERE K = 1").unwrap_err();
    assert_eq!(refused.code, Code::Constraint, "C references it: {refused:?}");
    assert_eq!(condition(&p, "RETURNED_SQLSTATE"), "23000");
    assert_eq!(given(&p), ["", "", "", "", "", ""], "P holds no privilege on C");
}

/// Schema A of `diagnosed`, with table U and domain PLUS. Assertion FEW
/// keeps T and U to at most four rows between them. PLUS has a constraint
/// ABOVE. P may insert into and read U, and CAST to PLUS.
fn asserted() -> Database {
    let db = diagnosed();
    let a = db.session("A");
    for sql in [
        "CREATE TABLE U (K INTEGER)",
        "GRANT SELECT, INSERT ON U TO P",
        "CREATE DOMAIN PLUS AS INTEGER CONSTRAINT ABOVE CHECK (VALUE > 0)",
        "GRANT USAGE ON DOMAIN PLUS TO P",
        "CREATE ASSERTION FEW CHECK ((SELECT COUNT(*) FROM T) + (SELECT COUNT(*) FROM U) < 5)",
    ] {
        a.run(sql).unwrap();
    }
    a.commit().unwrap();
    db
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §18.1 GR3f i, GR3f ii 2,
/// GR3j iv] an assertion broken is named, with the one table the
/// statement modified of those it reads. To a user other than its
/// schema's owner it is not named, though its table is.
#[test]
fn an_assertion_broken_is_named_18_1() {
    let db = asserted();
    let names = ["CONSTRAINT_CATALOG", "CONSTRAINT_SCHEMA", "CONSTRAINT_NAME", "TABLE_NAME"];
    let given = |s: &Session| names.map(|item| condition(s, item));
    let a = db.session("A");
    assert!(a.run("INSERT INTO U VALUES (1), (2)").is_err());
    assert_eq!(condition(&a, "RETURNED_SQLSTATE"), "23000");
    assert_eq!(given(&a), ["TURBOREL", "A", "FEW", "U"]);
    a.rollback().unwrap();
    let p = db.session("P");
    assert!(p.run("INSERT INTO A.U VALUES (1), (2)").is_err());
    assert_eq!(given(&p), ["", "", "", "U"], "P owns no schema of it");
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §18.1 GR3f i, GR3j iii, §6.10
/// GR13] a domain constraint a CAST breaks is named to anyone, and with no
/// table, as a domain's constraint is no table constraint.
#[test]
fn a_domain_constraint_broken_is_named_18_1() {
    let db = asserted();
    let names = ["CONSTRAINT_SCHEMA", "CONSTRAINT_NAME", "TABLE_NAME"];
    let p = db.session("P");
    assert!(p.run("INSERT INTO A.U VALUES (CAST(0 AS A.PLUS))").is_err());
    assert_eq!(condition(&p, "RETURNED_SQLSTATE"), "23000");
    assert_eq!(names.map(|item| condition(&p, item)), ["A", "ABOVE", ""]);
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §18.1 GR3f, §11.8 GR7] a
/// triggered data change violation names the foreign key and its table.
#[test]
fn a_triggered_data_change_violation_is_named_18_1() {
    let db = Database::new();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION A
           CREATE TABLE T (K INTEGER PRIMARY KEY, UP INTEGER CONSTRAINT LINK REFERENCES T ON UPDATE CASCADE)",
    )
    .unwrap();
    let a = db.session("A");
    a.run("INSERT INTO T VALUES (1, NULL)").unwrap();
    a.run("INSERT INTO T VALUES (2, 1)").unwrap();
    assert!(a.run("UPDATE T SET K = K + 10, UP = 1").is_err());
    assert_eq!(condition(&a, "RETURNED_SQLSTATE"), "27000");
    assert_eq!(["CONSTRAINT_NAME", "TABLE_NAME"].map(|item| condition(&a, item)), ["LINK", "T"]);
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §18.1 GR1b, §3.3.4.1] MORE is Y
/// when a statement raised a condition the area does not hold. That is a
/// second warning, or a warning an exception took the place of. MORE is N
/// when one warning was raised, for however many rows, or none.
#[test]
fn more_says_a_condition_was_left_out_18_1() {
    let db = diagnosed();
    let a = db.session("A");
    a.run("CREATE TABLE E (Z INTEGER)").unwrap();
    a.run("INSERT INTO E VALUES (NULL), (1)").unwrap();
    a.run("UPDATE T SET N = 'A'").unwrap();
    assert_eq!(statement(&a, "MORE"), "N");
    let cut = "CAST('LONG' AS CHAR(2))";
    assert_eq!(a.run(&format!("UPDATE T SET N = {cut}")).unwrap().sqlstate().as_str(), "01004", "each of 3 rows");
    assert_eq!(statement(&a, "MORE"), "N", "one condition");
    let two = format!("UPDATE T SET N = {cut} WHERE K = (SELECT MAX(Z) FROM E)");
    assert_eq!(a.run(&two).unwrap().sqlstate().as_str(), "01003", "the first kept");
    assert_eq!((statement(&a, "NUMBER"), statement(&a, "MORE")), ("1".into(), "Y".into()));
    assert!(a.run(&format!("UPDATE T SET K = -K, N = {cut}")).is_err());
    assert_eq!((condition(&a, "RETURNED_SQLSTATE"), statement(&a, "MORE")), ("23000".into(), "Y".into()), "the exception in its place");
    a.run("UPDATE T SET N = 'A'").unwrap();
    assert_eq!(statement(&a, "MORE"), "N", "of each statement");
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §18.1 SR1, SR2, GR2; §17.6]
/// refusals. A target its item's value cannot be assigned to, a number to a
/// character string or a character string to a number, is SQLCODE -103
/// [ISO/IEC 9075-2:2023 §23.1 SR1]. A condition number not exact with
/// scale 0 is -103, and one of no condition is -301 (SQLSTATE 35000). An
/// indicator on a target, or an item of no name, is a syntax error. GET
/// DIAGNOSTICS is not prepared (SQLSTATE 42000).
#[test]
fn what_get_diagnostics_refuses_18_1() {
    let db = diagnosed();
    let a = db.session("A");
    let mut p = targets();
    let code = |sql: &str, p: &mut Params| a.execute(sql, p).err().map(|e| (e.code, e.sqlstate().as_str().to_owned()));
    assert_eq!(code("GET DIAGNOSTICS TXT = NUMBER", &mut p).map(|c| c.0), Some(Code::SyntaxRule), "SR1");
    assert_eq!(code("GET DIAGNOSTICS NUM = MORE", &mut p).map(|c| c.0), Some(Code::SyntaxRule), "SR1");
    a.run("INSERT INTO T VALUES (9, 'I')").unwrap();
    assert_eq!(code("GET DIAGNOSTICS EXCEPTION 1.5 TXT = MESSAGE_TEXT", &mut p).map(|c| c.0), Some(Code::SyntaxRule), "SR2");
    for n in ["0", "2"] {
        let refused = code(&format!("GET DIAGNOSTICS EXCEPTION {n} TXT = MESSAGE_TEXT"), &mut p);
        assert_eq!(refused, Some((Code::Data, "35000".to_owned())), "GR2: {n}");
    }
    p = p.indicator("IND", 0);
    assert_eq!(code("GET DIAGNOSTICS NUM INDICATOR IND = NUMBER", &mut p).map(|c| c.0), Some(Code::Syntax));
    assert_eq!(code("GET DIAGNOSTICS NUM = NOTHING", &mut p).map(|c| c.0), Some(Code::Syntax));
    assert_eq!(statement(&a, "COMMAND_FUNCTION"), "INSERT", "the refusals left the area");
    let prepared = a.prepare("GET DIAGNOSTICS ? = NUMBER").err().map(|e| e.sqlstate().as_str().to_owned());
    assert_eq!(prepared.as_deref(), Some("42000"));
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §11.8 GR8, §18.1 GR3e] a
/// referential action on a row updated through a cursor still open
/// completes with the warning cursor operation conflict (SQLSTATE 01001),
/// naming the cursor. Once it is closed, there is no warning.
#[test]
fn a_cursor_operation_conflict_11_8() {
    let db = Database::new();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION A
           CREATE TABLE P (K INTEGER NOT NULL PRIMARY KEY)
           CREATE TABLE R (K INTEGER REFERENCES P ON UPDATE CASCADE, N CHAR(1))",
    )
    .unwrap();
    let a = db.session("A");
    a.run("INSERT INTO P VALUES (1), (2)").unwrap();
    a.run("INSERT INTO R VALUES (1, 'A'), (2, 'B')").unwrap();
    a.declare_cursor("DECLARE CR CURSOR FOR SELECT K FROM R WHERE K = 1 FOR UPDATE OF N").unwrap();
    let mut p = targets();
    a.execute("OPEN CR", &mut p).unwrap();
    a.execute("FETCH CR INTO NUM", &mut p).unwrap();
    a.execute("UPDATE R SET N = 'Z' WHERE CURRENT OF CR", &mut p).unwrap();
    let done = a.run("UPDATE P SET K = 3 WHERE K = 1").unwrap();
    assert_eq!(done.sqlstate().as_str(), "01001");
    assert_eq!((condition(&a, "RETURNED_SQLSTATE"), condition(&a, "CURSOR_NAME")), ("01001".into(), "CR".into()));
    a.execute("CLOSE CR", &mut p).unwrap();
    assert_eq!(a.run("UPDATE P SET K = 4 WHERE K = 3").unwrap().sqlstate().as_str(), "00000", "closed");
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §18.1 GR3g] a syntax error or
/// access rule violation for an inaccessible column names it with its
/// table. The column is one a privilege is refused on, or one a named table
/// does not have. No column is named for the privilege on a whole table.
#[test]
fn an_inaccessible_column_is_named_18_1() {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE T (K INTEGER, N INTEGER) GRANT SELECT, UPDATE (K) ON T TO B").unwrap();
    let b = db.session("B");
    let named = |s: &Session| ["RETURNED_SQLSTATE", "TABLE_NAME", "COLUMN_NAME"].map(|item| condition(s, item));
    assert!(b.run("UPDATE A.T SET N = 1").is_err());
    assert_eq!(named(&b), ["42000", "T", "N"], "UPDATE(N)");
    assert!(crate::common::rows(&b, "SELECT A.T.M FROM A.T").is_err());
    assert_eq!(named(&b), ["42000", "T", "M"], "no column M");
    assert!(b.run("UPDATE A.T SET M = 1").is_err());
    assert_eq!(named(&b), ["42000", "T", "M"], "no column M to set");
    assert!(b.run("INSERT INTO A.T (M) VALUES (1)").is_err());
    assert_eq!(named(&b), ["42000", "T", "M"], "no column M to insert");
    assert!(b.run("DELETE FROM A.T").is_err());
    assert_eq!(named(&b), ["42000", "T", ""], "DELETE, on the table");
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §9.1 GR3b, §18.1 GR1a] a string
/// a SELECT INTO cuts to fit its target is a warning, 01004, which
/// the area keeps. GET DIAGNOSTICS cutting one into its own target
/// completes with that warning too, and leaves the area as it was.
#[test]
fn a_string_cut_to_fit_is_a_warning() {
    let db = diagnosed();
    let a = db.session("A");
    let mut p = targets().declare("SHORT", DataType::character(1), Value::Null);
    let done = a.execute("SELECT N INTO SHORT FROM T WHERE K = 1", &mut p).unwrap();
    assert_eq!((done, p.value("SHORT").to_string()), (Completion::Warning(SqlState::STRING_TRUNCATED), "A".to_owned()));
    assert_eq!(condition(&a, "RETURNED_SQLSTATE"), "01004");
    let done = a.execute("GET DIAGNOSTICS SHORT = COMMAND_FUNCTION", &mut p).unwrap();
    assert_eq!((done, p.value("SHORT").to_string()), (Completion::Warning(SqlState::STRING_TRUNCATED), "S".to_owned()));
    assert_eq!((statement(&a, "COMMAND_FUNCTION"), condition(&a, "RETURNED_SQLSTATE")), ("SELECT".to_owned(), "01004".to_owned()));
}

/// The CATALOG_NAME of condition 1 as it is, padding and all, and its
/// SCHEMA_NAME, TABLE_NAME and COLUMN_NAME.
fn named(s: &Session) -> [String; 4] {
    let mut p = targets().declare("CAT", DataType::varying(128), Value::Null);
    s.execute("GET DIAGNOSTICS EXCEPTION 1 CAT = CATALOG_NAME", &mut p).unwrap();
    let catalog = p.value("CAT").to_string();
    [catalog, condition(s, "SCHEMA_NAME"), condition(s, "TABLE_NAME"), condition(s, "COLUMN_NAME")]
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §18.1 GR3g] a syntax error or
/// access rule violation names the table that caused it. That is the one a
/// statement inserts into, changes, defines, alters, drops or grants on,
/// or the one a FOREIGN KEY references, with the column REFERENCES is
/// refused on, or a table of a `<schema definition>`. A declared local
/// temporary table has <space>s as its CATALOG_NAME and MODULE as its
/// SCHEMA_NAME [GR3g i].
#[test]
fn a_syntax_error_names_its_table_18_1() {
    let db = diagnosed();
    db.schema("CREATE SCHEMA AUTHORIZATION P").unwrap();
    let a = db.session("A");
    let cases = [
        ("CREATE TABLE T (X INTEGER)", "T", ""),
        ("INSERT INTO T VALUES (9, 'Z', 9)", "T", ""),
        ("UPDATE T SET N = 1", "T", ""),
        ("ALTER TABLE T ADD CONSTRAINT POSITIVE CHECK (K > 1)", "T", ""),
        ("DROP TABLE NOPE CASCADE", "NOPE", ""),
        ("CREATE VIEW W AS SELECT K FROM T UNION SELECT K, N FROM T", "W", ""),
        ("GRANT UPDATE (NOPE) ON T TO P", "T", "NOPE"),
        ("CREATE TABLE D (K INTEGER REFERENCES NOPE)", "NOPE", ""),
        ("CREATE TABLE D (N CHAR(2) REFERENCES T (N))", "T", ""),
        ("CREATE TABLE D (N CHAR(2) REFERENCES T)", "T", ""),
    ];
    for (sql, table, column) in cases {
        assert!(a.run(sql).is_err(), "{sql}");
        assert_eq!(named(&a)[1..], ["A".to_owned(), table.to_owned(), column.to_owned()], "{sql}");
    }
    let catalog = named(&a)[0].clone();
    assert!(!catalog.trim().is_empty(), "the catalog's name");
    let p = db.session("P");
    assert_eq!(p.run("CREATE TABLE D (K INTEGER REFERENCES A.T (K))").err().map(|e| e.code), Some(Code::Privilege));
    assert_eq!(named(&p), [catalog.clone(), "A".into(), "T".into(), "K".into()], "REFERENCES (K)");
    assert!(p.direct("CREATE SCHEMA PX AUTHORIZATION P CREATE TABLE E (X INTEGER, X INTEGER)").is_err());
    assert_eq!(named(&p)[1..], ["PX".to_owned(), "E".to_owned(), String::new()], "a <schema definition>'s");
    assert!(p.run("DECLARE LOCAL TEMPORARY TABLE MODULE.M (X INTEGER, X INTEGER)").is_err());
    assert_eq!(named(&p), [" ".to_owned(), "MODULE".into(), "M".into(), String::new()], "declared");
}
