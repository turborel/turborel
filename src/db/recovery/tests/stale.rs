//! Stale entries of an index whose structure the log holds, taken back
//! once every record is replayed (RULES.md D1584, D25).

use std::sync::Arc;

use crate::db::{Database, OpenOptions, Opened};
use crate::disk::io::FileSystem;
use crate::disk::memory::MemoryFileSystem;
use crate::threads::JobPolicy;
use crate::value::{Decimal, Value};

/// `n` as a number.
fn number(n: i64) -> Value {
    Value::Exact(Decimal::new(i128::from(n), 0))
}

/// The database kept in `fs`, collecting and checkpointing only when asked.
fn on_files(fs: &Arc<dyn FileSystem>) -> (Database, Opened) {
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    let opened = db.open_files(fs, std::path::Path::new("/stale"), &OpenOptions::default()).unwrap();
    db.set_setting("CHECKPOINT.AFTER_CHANGES", &number(i64::MAX)).unwrap();
    db.set_setting("CHECKPOINT.AFTER_BYTES", &number(i64::MAX)).unwrap();
    db.set_setting("CHECKPOINT.AFTER_MS", &number(0)).unwrap();
    (db, opened)
}

/// Inserts rows `from` to `to` through `db` and commits.
fn insert(db: &Database, from: u32, to: u32) {
    let s = db.session("S");
    let rows: Vec<String> = (from..to).map(|n| format!("({n}, TO_VECTOR('[{n}, 2, 3, 4]', 4, 'FLOAT32'))")).collect();
    s.run(&format!("INSERT INTO T VALUES {}", rows.join(", "))).unwrap();
    s.commit().unwrap();
}

/// Verifies: [DESIGN] RULES.md D1584, D25. An HNSW index, whose structure
/// the log holds, has 50 of its 300 rows deleted and committed, their
/// entries awaiting a collection, when a checkpoint is taken. 100 rows are
/// inserted and committed after it, and the database crashes, the
/// collection lost. Opened again, it replays the changes of the structure
/// the 100 inserts made, then takes back the 50 stale entries, so the
/// index is sound and holds an entry for each of the 350 rows. Regression
/// test (R-TEST-7). Recovery took a stale entry back as it met its record,
/// before the records of the changes after the checkpoint, so its change
/// took their numbers, they were passed over as held, and the open failed
/// on a change naming a node never added.
#[test]
fn stale_entries_of_a_logged_structure_are_taken_back_after_its_changes_replay() {
    let fs: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let (crashed, _) = on_files(&fs);
    crashed.schema("CREATE SCHEMA AUTHORIZATION S CREATE TABLE T (N INTEGER, V VECTOR(4, FLOAT32))").unwrap();
    let s = crashed.session("S");
    s.run("CREATE INDEX T_V ON T (V) USING hnsw WITH (HNSW.M = 4, HNSW.EF_CONSTRUCTION = 8)").unwrap();
    s.commit().unwrap();
    insert(&crashed, 0, 300);
    s.run("DELETE FROM T WHERE N < 50").unwrap();
    s.commit().unwrap();
    crashed.checkpoint().unwrap();
    insert(&crashed, 300, 400);
    drop((s, crashed));
    let (db, opened) = on_files(&fs);
    assert!(matches!(opened, Opened::Recovered(_)), "{opened:?}");
    let contents = Arc::clone(db.snapshot().unwrap().index_of("T_V").unwrap()).contents().unwrap();
    assert!(contents.broken.is_empty(), "{:?}", contents.broken);
    assert_eq!(contents.entries.len(), 350, "an entry for each row and none of a row deleted");
}
