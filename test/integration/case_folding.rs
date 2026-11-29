//! UPPER and LOWER of every character that has a case [ISO/IEC 9075-2:2023
//! §6.33 GR7] (RULES.md D1445), of character strings and large objects,
//! read row by row and by batches; a fold longer than its type cut with
//! the warning 01004, or refused where it is stored too long; and an index
//! of a fold, and DISTINCT values of one in their order, keyed by the
//! full fold.

use turborel::db::{Completion, Database, Session};
use turborel::error::{Code, SqlState};
use turborel::params::Params;

use crate::common::{exec, failure, rows};

/// The keys of N's and P's rows of other names end here, so a probe of
/// N's index reads fewer rows than a scan.
const FILLER: i32 = 300;

/// Schema A: T, of a key K and of strings of a CHARACTER VARYING(20) L, a
/// CHARACTER VARYING(6) V, a CHARACTER(6) F and a CLOB C, its fourth row
/// all nulls; S, of a CHARACTER VARYING(6) and a CHARACTER(7); and N, of
/// names, five of them folding to two words and the rest others, with P
/// its twin of no index.
fn folded_db() -> (Database, Session) {
    let db = Database::new();
    db.schema(
        "CREATE SCHEMA AUTHORIZATION A
           CREATE TABLE T (K INTEGER, L VARCHAR(20), V VARCHAR(6), F CHAR(6), C CLOB(1K))
           CREATE TABLE S (V VARCHAR(6), F CHAR(7))
           CREATE TABLE N (K INTEGER, NAME VARCHAR(20))
           CREATE TABLE P (K INTEGER, NAME VARCHAR(20))",
    )
    .unwrap();
    let a = db.session("A");
    a.run(
        "INSERT INTO T VALUES (1, 'Straße', 'straße', 'straße', 'Straße'), (2, 'Éclair déjà', 'éa', 'ß', 'Éclair'),
           (3, 'İz ǅ ΣΑΣ ﬁ', 'ab', 'ab', 'ﬁ'), (4, NULL, NULL, NULL, NULL)",
    )
    .unwrap();
    let filler: Vec<String> = (10..FILLER).map(|k| format!("({k}, 'name{k}')")).collect();
    for table in ["N", "P"] {
        a.run(&format!("INSERT INTO {table} VALUES (1, 'straße'), (2, 'STRASSE'), (3, 'Strasse'), (4, 'éclair'), (5, 'ÉCLAIR')")).unwrap();
        a.run(&format!("INSERT INTO {table} VALUES {}", filler.join(", "))).unwrap();
    }
    a.commit().unwrap();
    (db, a)
}

/// The rows of the query `sql` and the warning it completed with, read
/// row by row (EXECUTOR.BATCHES OFF), then by batches, the two the same,
/// or the query named.
fn both_ways(s: &Session, sql: &str) -> (Vec<String>, Option<SqlState>) {
    let mut seen = Vec::new();
    for batches in ["OFF", "ON"] {
        exec(s, &format!("SET EXECUTOR.BATCHES = '{batches}'")).unwrap();
        let read = rows(s, sql).unwrap_or_else(|e| panic!("{sql}: {e:?}"));
        seen.push((read, s.warning()));
    }
    let batched = seen.pop().unwrap();
    assert_eq!(seen.pop().unwrap(), batched, "{sql}");
    batched
}

/// The rows `strings` are, as `rows` gives them.
fn read(strings: &[&str]) -> Vec<String> {
    strings.iter().map(|s| (*s).to_owned()).collect()
}

/// Verifies: [ISO/IEC 9075-2:2023 §6.33 GR7b, GR7d] UPPER and LOWER fold
/// every character that has a case, of a CHARACTER VARYING and of a CLOB:
/// `é` to `É`, `ß` to `SS`, the ligature `ﬁ` to `FI`, the title case `ǅ` to
/// `Ǆ` and `ǆ`, `İ` to `i` and a combining dot above, and a sigma to `σ`
/// wherever it stands; a null to a null; none warned of, each fold within
/// its type.
#[test]
fn every_character_with_a_case_folds_6_33() {
    let (_db, a) = folded_db();
    let strings = both_ways(&a, "SELECT UPPER(L), LOWER(L) FROM T WHERE K < 4 ORDER BY K");
    let expected = ["STRASSE,straße", "ÉCLAIR DÉJÀ,éclair déjà", "İZ Ǆ ΣΑΣ FI,i\u{307}z ǆ σασ ﬁ"];
    assert_eq!(strings, (read(&expected), None));
    let lobs = both_ways(&a, "SELECT CAST(UPPER(C) AS VARCHAR(20)), CAST(LOWER(C) AS VARCHAR(20)) FROM T WHERE K < 4 ORDER BY K");
    assert_eq!(lobs, (read(&["STRASSE,straße", "ÉCLAIR,éclair", "FI,ﬁ"]), None));
    assert_eq!(both_ways(&a, "SELECT K FROM T WHERE UPPER(L) IS NULL AND LOWER(C) IS NULL"), (read(&["4"]), None));
}

/// Verifies: [ISO/IEC 9075-2:2023 §6.33 SR9, GR7c, GR7g] a fold is of its
/// string's type, so one longer than that type's length is cut to it:
/// with the warning 01004 if a character cut is not a space, of CHARACTER
/// VARYING, of CHARACTER and of a literal, whose fold is not folded away
/// as the statement is planned; without it if only spaces are cut; a fold
/// no longer than its string, as `é` to `É`, cut not at all.
#[test]
fn a_fold_longer_than_its_type_is_cut_with_a_warning_6_33() {
    let (_db, a) = folded_db();
    let cut = Some(SqlState::STRING_TRUNCATED);
    let cases: [(&str, &[&str], Option<SqlState>); 7] = [
        ("SELECT UPPER(V) FROM T WHERE K = 1", &["STRASS"], cut),
        ("SELECT CHAR_LENGTH(UPPER(V)) FROM T WHERE K = 1", &["6"], cut),
        ("SELECT UPPER(V) FROM T WHERE K IN (2, 3) ORDER BY K", &["ÉA", "AB"], None),
        ("SELECT UPPER(F) FROM T WHERE K = 1", &["STRASS"], cut),
        ("SELECT UPPER(F) FROM T WHERE K = 2", &["SS    "], None),
        ("SELECT UPPER('ß') FROM T WHERE K = 1", &["S"], cut),
        ("SELECT LOWER('İ'), K FROM T WHERE K = 1", &["i,1"], cut),
    ];
    for (sql, expected, warned) in cases {
        assert_eq!(both_ways(&a, sql), (read(expected), warned), "{sql}");
    }
}

/// Verifies: [ISO/IEC 9075-2:2023 §9.2 GR3b ii, GR3b v, §6.33 GR7g] a fold
/// that fits its own type but not the column it is stored in is refused,
/// string data, right truncation (22001), and one that fits is stored
/// whole; a fold its own type cut is stored with the warning 01004.
#[test]
fn a_fold_stored_too_long_is_refused_9_2() {
    let (_db, a) = folded_db();
    let refused = failure(a.execute("INSERT INTO S (V) SELECT UPPER(L) FROM T WHERE K = 1", &mut Params::new()));
    assert_eq!(refused, (Code::Data, "22001".to_owned()));
    assert_eq!(exec(&a, "INSERT INTO S (F) SELECT UPPER(L) FROM T WHERE K = 1"), Ok(Completion::Success));
    assert_eq!(exec(&a, "INSERT INTO S (V) VALUES (UPPER('straße'))"), Ok(Completion::Warning(SqlState::STRING_TRUNCATED)));
    assert_eq!(rows(&a, "SELECT V FROM S WHERE V IS NOT NULL").unwrap(), ["STRASS"]);
    assert_eq!(rows(&a, "SELECT F FROM S WHERE F IS NOT NULL").unwrap(), ["STRASSE"]);
}

/// Verifies: [EXTENSION] [ISO/IEC 9075-2:2023 §6.33 GR7d] RULES.md D92,
/// D1445 an index of UPPER(NAME) is keyed by the full fold, so a probe
/// finds `straße` by `STRASSE` and `éclair` by `ÉCLAIR`, the rows a scan
/// finds; and DISTINCT values of UPPER(NAME) are one of each word,
/// ordered by the same call, which ORDER BY finds in the select list.
#[test]
fn an_index_and_an_ordering_of_a_fold_take_the_full_fold() {
    let (_db, a) = folded_db();
    a.run("CREATE INDEX N_UP ON N ((UPPER(NAME)))").unwrap();
    for (word, keys) in [("STRASSE", ["1", "2", "3"].as_slice()), ("ÉCLAIR", &["4", "5"])] {
        let sql = format!("SELECT K FROM N WHERE UPPER(NAME) = '{word}' ORDER BY K");
        let shown = a.explain(&sql, &Params::new()).unwrap();
        assert!(shown.contains("N_UP"), "{sql}: {shown}");
        assert_eq!(rows(&a, &sql).unwrap(), keys, "{sql}");
        assert_eq!(rows(&a, &sql.replace(" N ", " P ")).unwrap(), keys, "{sql} scanned");
    }
    let distinct = "SELECT DISTINCT UPPER(NAME) FROM N WHERE K < 10 ORDER BY UPPER(NAME)";
    assert_eq!(both_ways(&a, distinct), (read(&["STRASSE", "ÉCLAIR"]), None));
}
