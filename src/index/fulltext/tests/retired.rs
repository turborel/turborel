//! A full-text index's statistics as writes retire its documents (RULES.md
//! D3082, R-TEST-1, R-TEST-2). A document stops counting at the write that
//! replaces or deletes the version holding it, and its undo counts it
//! again, so Rank is the same before and after the old versions are
//! collected.

use crate::db::{Database, Session};

/// The ranks of F's rows best for one pattern, ties by key.
const RANKED: &str = r#"SELECT K, RANK(B, '"grove2" | "grove5"') AS R FROM F ORDER BY R DESC NULLS LAST, K FETCH FIRST 10 ROWS ONLY"#;

/// Schema A's table F of 400 rows of text and its full-text index FB.
fn database() -> (Database, Session) {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE F (K INTEGER NOT NULL, B VARCHAR(100), G INTEGER)").unwrap();
    let a = db.session("A");
    let values: Vec<String> = (0_u32..400).map(|k| format!("({k}, 'row{k} grove{} birch', {})", k % 7, k % 3)).collect();
    a.run(&format!("INSERT INTO F VALUES {}", values.join(", "))).unwrap();
    a.commit().unwrap();
    a.run("CREATE INDEX FB ON F (B) USING fulltext").unwrap();
    a.commit().unwrap();
    (db, a)
}

/// The keys and ranks `RANKED` gives `a`, its transaction kept.
fn ranks(a: &Session) -> Vec<String> {
    let mut cursor = a.open_cursor(RANKED).unwrap();
    let mut rows = Vec::new();
    while let Some(row) = cursor.fetch().unwrap() {
        rows.push(format!("{row:?}"));
    }
    rows
}

/// The ranks `RANKED` gives `a` in a transaction of their own.
fn committed(a: &Session) -> Vec<String> {
    let found = ranks(a);
    a.commit().unwrap();
    found
}

/// Verifies: [DESIGN] RULES.md D3082. An update and a delete of rows of
/// F's index stop counting the documents they replaced at the write, so
/// the ranks they leave are those once the old versions are collected. A
/// rollback counts them again, and the ranks are those before.
#[test]
fn a_document_stops_counting_at_the_write_that_retires_it() {
    let (db, a) = database();
    let before = committed(&a);
    a.run("UPDATE F SET B = B || ' changed' WHERE G = 0").unwrap();
    a.commit().unwrap();
    let updated = committed(&a);
    assert_ne!(updated, before, "the update changed the ranks");
    db.maintain().unwrap();
    assert_eq!(committed(&a), updated, "the versions collected after the update");
    a.run("DELETE FROM F WHERE G = 1").unwrap();
    a.commit().unwrap();
    let deleted = committed(&a);
    db.maintain().unwrap();
    assert_eq!(committed(&a), deleted, "the versions collected after the delete");
    a.run("UPDATE F SET B = 'grove2 grove2 grove5' WHERE G = 2").unwrap();
    a.run("DELETE FROM F WHERE K < 30").unwrap();
    let inside = ranks(&a);
    a.rollback().unwrap();
    assert_ne!(inside, deleted, "the writes rolled back changed the ranks");
    assert_eq!(committed(&a), deleted, "the writes rolled back");
    db.maintain().unwrap();
    assert_eq!(committed(&a), deleted, "the versions of the writes rolled back collected");
}
