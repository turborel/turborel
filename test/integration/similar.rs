//! The `<similar predicate>` [ISO/IEC 9075-2:2023 §8.6; RULES.md D1446]
//! and the `<normalized predicate>` [§8.12]: what they are true of, in a
//! WHERE clause, a select list and a simple CASE, and what they refuse.

use crate::common::{broke, exec, expected, fetched, refused, rows, setup};

/// Verifies: [ISO/IEC 9075-2:2023 §8.6 SR2, GR4, GR8] SIMILAR is true if
/// the whole value is an element of the pattern's language, NOT SIMILAR
/// its negation; unknown if the value, the pattern or the escape is null;
/// a pattern from a column taken; a column named SIMILAR still a column.
#[test]
fn similar_predicate_8_6() {
    let db = setup();
    let s = db.session("APP");
    assert_eq!(rows(&s, "SELECT ID FROM T WHERE NAME SIMILAR TO '(ANN|BOB)' ORDER BY ID"), expected(&["1", "2"]));
    assert_eq!(rows(&s, "SELECT ID FROM T WHERE NAME NOT SIMILAR TO 'A%' ORDER BY ID"), expected(&["2"]));
    let q = "SELECT ID, NAME SIMILAR TO '[A-C][[:UPPER:]]{2}', NAME SIMILAR TO 'B_B' ESCAPE CAST(NULL AS CHAR(1)) FROM T ORDER BY ID";
    assert_eq!(rows(&s, q), expected(&["1,TRUE,NULL", "2,TRUE,NULL", "3,NULL,NULL"]));
    let q =
        "VALUES ('abc' SIMILAR TO 'b', 'abc' SIMILAR TO '%b%', 'a%' SIMILAR TO 'a!%' ESCAPE '!', 'ab' SIMILAR TO CAST(NULL AS VARCHAR(2)))";
    assert_eq!(rows(&s, q), expected(&["FALSE,TRUE,TRUE,NULL"]));
    assert_eq!(rows(&s, "SELECT COUNT(*) FROM T WHERE (NAME SIMILAR TO 'x') IS UNKNOWN"), expected(&["1"]));
    exec(&s, "CREATE TABLE PATTERNS (PAT VARCHAR(10), SIMILAR INTEGER)").unwrap();
    exec(&s, "INSERT INTO PATTERNS VALUES ('A%', 1), ('%B', 2)").unwrap();
    let q = "SELECT PAT, ID, SIMILAR FROM T, PATTERNS WHERE NAME SIMILAR TO PAT ORDER BY PAT, ID";
    assert_eq!(rows(&s, q), expected(&["%B,2,2", "A%,1,1"]));
    assert_eq!(rows(&s, "SELECT SIMILAR FROM PATTERNS WHERE SIMILAR = 2"), expected(&["2"]));
}

/// Verifies: [ISO/IEC 9075-2:2023 §8.6 SR4, GR8, NOTE 345] a value is
/// similar if it equals an element under the predicate's collation: under
/// PAD SPACE, the default's pad, with spaces added to either, so a CHAR
/// column's padding matches; under UCS_BASIC of NO PAD not; under a
/// collation that compares other than each character as itself refused
/// (IA061, SQLCODE -103); a character large object matched as it is read.
#[test]
fn similar_under_a_collation_8_6() {
    let db = setup();
    let s = db.session("APP");
    assert_eq!(rows(&s, "VALUES ('ab  ' SIMILAR TO 'ab', 'ab' SIMILAR TO 'ab   ')"), expected(&["TRUE,TRUE"]));
    db.schema(
        "CREATE SCHEMA AUTHORIZATION A
           CREATE COLLATION BYTES FOR SQL_TEXT FROM UCS_BASIC NO PAD
           CREATE TABLE TIGHT (K INTEGER, S VARCHAR(8) COLLATE A.BYTES)",
    )
    .unwrap();
    let a = db.session("A");
    exec(&a, "INSERT INTO TIGHT VALUES (1, 'ab  '), (2, 'ab')").unwrap();
    let q = "SELECT K FROM TIGHT WHERE S SIMILAR TO 'ab'";
    assert_eq!(fetched(&a, q).map_err(|e| e.to_string()), Ok(1));
    assert_eq!(rows(&a, q), expected(&["2"]));
    assert_eq!(rows(&s, "SELECT ID FROM T WHERE NAME SIMILAR TO 'ANN' OR NAME SIMILAR TO 'BOB {2}' ORDER BY ID"), expected(&["1", "2"]));
    let q = "SELECT C SIMILAR TO 'ab', C SIMILAR TO 'ab {4}', C SIMILAR TO 'b%' FROM (VALUES (CAST('ab  ' AS CLOB))) AS V (C)";
    assert_eq!(rows(&s, q), expected(&["TRUE,TRUE,FALSE"]));
    let q = "SELECT ID FROM T WHERE NAME COLLATE CASE_INSENSITIVE SIMILAR TO 'a%'";
    assert_eq!(refused(&s, q), broke(-103, "42000", "§8.6 SR4"));
}

/// Verifies: [ISO/IEC 9075-2:2023 §8.6 SR1, GR2, GR3] what SIMILAR
/// refuses: an operand no character string, or a row, SQLCODE -103; a
/// pattern no regular expression 2201B; an escape not one character
/// 22019; an escape the pattern gives a meaning written alone 2200C; the
/// escape `:` beside a character set identifier 2200B.
#[test]
fn similar_refusals_8_6() {
    let db = setup();
    let s = db.session("APP");
    assert_eq!(refused(&s, "VALUES ('a' SIMILAR TO '(a')"), broke(-301, "2201B", "§8.6 GR2"));
    assert_eq!(refused(&s, "SELECT ID FROM T WHERE NAME SIMILAR TO 'A{0}'"), broke(-301, "2201B", "§8.6 GR2"));
    assert_eq!(refused(&s, "VALUES ('a' SIMILAR TO 'a' ESCAPE '!!')"), broke(-301, "22019", "§8.6 GR3a"));
    assert_eq!(refused(&s, "VALUES ('a' SIMILAR TO 'a' ESCAPE '')"), broke(-301, "22019", "§8.6 GR3a"));
    assert_eq!(refused(&s, "VALUES ('a%' SIMILAR TO 'a%' ESCAPE '%')"), broke(-301, "2200C", "§8.6 GR3b"));
    assert_eq!(refused(&s, "VALUES ('1' SIMILAR TO '[[:DIGIT:]]' ESCAPE ':')"), broke(-301, "2200B", "§8.6 GR3c"));
    assert_eq!(refused(&s, "VALUES (1 SIMILAR TO '1')"), broke(-103, "42000", "§8.6 SR1"));
    assert_eq!(refused(&s, "VALUES ('1' SIMILAR TO '1' ESCAPE 1)"), broke(-103, "42000", "§8.6 SR1"));
    assert_eq!(refused(&s, "SELECT ID FROM T WHERE (ID, NAME) SIMILAR TO 'a'"), broke(-103, "42000", "§8.6 SR1"));
}

/// Verifies: [ISO/IEC 9075-2:2023 §8.12 SR1, SR2, SR3, GR1] IS NORMALIZED
/// is of NFC if no `<normal form>` is written and of the form written
/// else, IS NOT its negation, unknown of the null value: of ASCII, a
/// composed letter, its decomposition and a compatibility character, each
/// in the forms it is; in a WHERE clause; a character large object too;
/// a column named NORMALIZED still a column; a value no character string,
/// or a row, refused (SQLCODE -103).
#[test]
fn normalized_predicate_8_12() {
    let db = setup();
    let s = db.session("APP");
    let q = "VALUES ('abc' IS NORMALIZED, 'é' IS NORMALIZED, 'e\u{301}' IS NORMALIZED, 'e\u{301}' IS NFD NORMALIZED, 'é' IS NOT NFD NORMALIZED)";
    assert_eq!(rows(&s, q), expected(&["TRUE,TRUE,FALSE,TRUE,TRUE"]));
    let q = "VALUES ('\u{FB01}' IS NFC NORMALIZED, '\u{FB01}' IS NFKC NORMALIZED, '\u{FB01}' IS NFKD NORMALIZED, '\u{FB01}' IS NOT NFD NORMALIZED)";
    assert_eq!(rows(&s, q), expected(&["TRUE,FALSE,FALSE,FALSE"]));
    let q = "VALUES (CAST(NULL AS VARCHAR(3)) IS NORMALIZED, CAST(NULL AS VARCHAR(3)) IS NOT NFKC NORMALIZED, CAST('e\u{301}' AS CLOB) IS NFKD NORMALIZED)";
    assert_eq!(rows(&s, q), expected(&["NULL,NULL,TRUE"]));
    assert_eq!(rows(&s, "SELECT ID FROM T WHERE NAME IS NORMALIZED ORDER BY ID"), expected(&["1", "2"]));
    exec(&s, "CREATE TABLE FORMS (NORMALIZED VARCHAR(5), NFC INTEGER)").unwrap();
    exec(&s, "INSERT INTO FORMS VALUES ('e\u{301}', 1), ('é', 2)").unwrap();
    assert_eq!(rows(&s, "SELECT NFC FROM FORMS WHERE NORMALIZED IS NOT NORMALIZED"), expected(&["1"]));
    assert_eq!(rows(&s, "SELECT NFC FROM FORMS WHERE NORMALIZED IS NFD NORMALIZED ORDER BY NFC"), expected(&["1"]));
    assert_eq!(refused(&s, "VALUES (1 IS NORMALIZED)"), broke(-103, "42000", "§8.12 SR1"));
    assert_eq!(refused(&s, "SELECT ID FROM T WHERE (NAME, NAME) IS NORMALIZED"), broke(-103, "42000", "§8.12 SR1"));
}

/// Verifies: [ISO/IEC 9075-2:2023 §6.12 SR2f ii, CR2] SIMILAR and IS
/// NORMALIZED, with NOT and without, as `<when operand>`s of a simple
/// CASE, the case operand their first part, in one list beside another
/// predicate's part; a column named SIMILAR or NORMALIZED a value there.
#[test]
fn case_when_similar_and_normalized_6_12() {
    let db = setup();
    let s = db.session("APP");
    let q =
        "SELECT ID, CASE NAME WHEN SIMILAR TO 'A%' THEN 'a' WHEN NOT SIMILAR TO '%B%', IS NULL THEN 'none' ELSE 'b' END FROM T ORDER BY ID";
    assert_eq!(rows(&s, q), expected(&["1,a   ", "2,b   ", "3,none"]));
    let q = "SELECT CASE W WHEN IS NFC NORMALIZED THEN 'nfc' WHEN IS NOT NFKD NORMALIZED THEN 'no' WHEN IS NORMALIZED THEN 'never' \
             ELSE 'nfd' END FROM (VALUES ('é'), ('e\u{301}'), ('\u{FB01}')) AS V (W) ORDER BY 1";
    assert_eq!(rows(&s, q), expected(&["nfc  ", "nfc  ", "nfd  "]));
    exec(&s, "CREATE TABLE WORDS (SIMILAR INTEGER, NORMALIZED INTEGER)").unwrap();
    exec(&s, "INSERT INTO WORDS VALUES (1, 2)").unwrap();
    let q = "SELECT CASE 2 WHEN SIMILAR THEN 'similar' WHEN NORMALIZED THEN 'normalized' END FROM WORDS";
    assert_eq!(rows(&s, q), expected(&["normalized"]));
    let q = "SELECT CASE 'ab' WHEN SIMILAR TO 'a_', 'x' THEN 'yes' END, CASE 'x' WHEN NOT SIMILAR TO 'a_', 'y' THEN 'yes' END FROM WORDS";
    assert_eq!(rows(&s, q), expected(&["yes,yes"]));
}
