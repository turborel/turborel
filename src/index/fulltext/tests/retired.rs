//! A full-text index's statistics as writes retire its documents (RULES.md
//! D3082, R-TEST-1, R-TEST-2). A document stops counting at the write that
//! replaces or deletes the version holding it, and its undo counts it
//! again, so Rank is the same before and after the old versions are
//! collected, and after a crash. A replica's are in
//! `db/recovery/mend/replica.rs`.

use std::path::Path;
use std::sync::Arc;

use super::{FullTextIndex, Key, Totals, doc, index};
use crate::db::{Database, OpenOptions, Opened, Session};
use crate::disk::io::FileSystem;
use crate::disk::memory::MemoryFileSystem;
use crate::index::Index;
use crate::txn::Held;

/// The ranks of F's rows best for one pattern, ties by key.
const RANKED: &str = r#"SELECT K, RANK(B, '"grove2" | "grove5"') AS R FROM F ORDER BY R DESC NULLS LAST, K FETCH FIRST 10 ROWS ONLY"#;

/// Schema A's table F of 400 rows of text and its full-text index FB.
fn database() -> (Database, Session) {
    let db = Database::new();
    let a = made(&db);
    (db, a)
}

/// Makes F and FB in `db`, and gives A's session.
fn made(db: &Database) -> Session {
    db.schema("CREATE SCHEMA AUTHORIZATION A CREATE TABLE F (K INTEGER NOT NULL, B VARCHAR(100), G INTEGER)").unwrap();
    let a = db.session("A");
    let values: Vec<String> = (0_u32..400).map(|k| format!("({k}, 'row{k} grove{} birch', {})", k % 7, k % 3)).collect();
    a.run(&format!("INSERT INTO F VALUES {}", values.join(", "))).unwrap();
    a.commit().unwrap();
    a.run("CREATE INDEX FB ON F (B) USING fulltext").unwrap();
    a.commit().unwrap();
    a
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

/// Kiwi's document and lemon's in row 1 of an index, its old version's
/// and its new one's, and the totals of both and of the new alone.
fn two_versions() -> (Arc<FullTextIndex>, Key, (Totals, Totals)) {
    let index = index();
    let old = doc("kiwi mango");
    index.insert(old.clone(), 1).unwrap();
    index.insert(doc("lemon mango"), 1).unwrap();
    (index, old, (Totals { documents: 2, length: 4 }, Totals { documents: 1, length: 2 }))
}

/// The documents holding kiwi and mango, as `index`'s statistics count them.
fn held(index: &FullTextIndex) -> (u64, u64) {
    (index.statistics("kiwi").unwrap().documents, index.statistics("mango").unwrap().documents)
}

/// Verifies: [DESIGN] RULES.md D3082. Of an index alone, a count retired
/// leaves its document out of the totals and its terms' statistics once
/// every count is, and put back counts it again. None is retired of a
/// document not held, nor past its counts, nor put back past them.
#[test]
fn a_retired_count_is_left_out_and_put_back() {
    let (index, old, (both, one)) = two_versions();
    assert!(index.retire(&old, 1, true).unwrap());
    assert!(!index.retire(&old, 1, true).unwrap(), "every count retired");
    assert!(!index.retire(&doc("pear"), 1, true).unwrap(), "none held");
    assert_eq!((index.totals().unwrap(), held(&index)), (one, (0, 1)));
    assert!(index.retire(&old, 1, false).unwrap());
    assert!(!index.retire(&old, 1, false).unwrap(), "none retired");
    assert_eq!((index.totals().unwrap(), held(&index)), (both, (1, 2)), "put back");
}

/// Verifies: [DESIGN] RULES.md D3082. A count added to a document wholly
/// retired counts it again, a remove takes a retired count first, and the
/// last count of a document wholly retired leaves the statistics as they
/// were, with none left to put back.
#[test]
fn a_retired_count_is_taken_first() {
    let (index, old, (both, one)) = two_versions();
    assert!(index.retire(&old, 1, true).unwrap());
    index.insert(old.clone(), 1).unwrap();
    assert_eq!(index.totals().unwrap(), both, "counted again");
    index.remove(&old, 1).unwrap();
    assert_eq!(index.totals().unwrap(), both, "the retired count taken first");
    assert!(index.retire(&old, 1, true).unwrap());
    index.remove(&old, 1).unwrap();
    assert_eq!((index.totals().unwrap(), held(&index)), (one, (0, 1)), "taken as it was left out");
    assert!(!index.retire(&old, 1, false).unwrap(), "none left to put back");
}

/// Verifies: [DESIGN] RULES.md D3082. A database that crashed after an
/// update committed and with another under way opens with the ranks the
/// first left, as recovery takes back the versions both replaced and the
/// writes of the one under way. A checkpoint while it is under way writes
/// its records to the log and its changes to the image, so recovery meets
/// them and undoes them.
#[test]
fn a_crash_leaves_the_ranks_the_committed_writes_left() {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let open = || {
        let db = Database::new();
        let opened = db.open_files(&fs, Path::new("/retired"), &OpenOptions::default()).unwrap();
        (db, opened)
    };
    let (crashed, _) = open();
    let a = made(&crashed);
    a.run("UPDATE F SET B = B || ' changed' WHERE G = 0").unwrap();
    a.commit().unwrap();
    let updated = committed(&a);
    a.run("UPDATE F SET B = 'grove2 grove2 grove5' WHERE G = 2").unwrap();
    a.run("DELETE FROM F WHERE K < 30").unwrap();
    assert_ne!(ranks(&a), updated, "the writes under way changed the ranks");
    crashed.checkpoint().unwrap();
    // The database retired serves no call, so the session's transaction
    // is never committed, as after a crash (RULES.md D57, D1259).
    crashed.snapshot().unwrap().tx.hold(Some(Held::Retired));
    drop((a, crashed));
    let (db, opened) = open();
    assert!(matches!(opened, Opened::Recovered(report) if report.undone > 0), "the writes under way undone: {opened:?}");
    let again = db.session("A");
    assert_eq!(committed(&again), updated, "opened again");
    db.maintain().unwrap();
    assert_eq!(committed(&again), updated, "collected after");
}
