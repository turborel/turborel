//! What a database grows on its own, held within STORAGE.MAX_BYTES
//! (RULES.md D3420 to D3424, D3926). A checkpoint comes due as the log and
//! the side files reach the room the limit leaves free, so the log a
//! recovery reads is bounded too. A spill file grows only as the room
//! admits, whether a query or a recovery spills, and one refused is
//! SQLSTATE 53100 and told. A state transfer's staged files count as they
//! are written. What a process killed left in `tmp/` and `transfer/` is
//! removed as the next opens, so it takes no room.

use std::path::Path;
use std::sync::Arc;

use turborel::db::{Database, OpenOptions, Standby};
use turborel::diagnostics::{Event, StorageBound};
use turborel::disk::io::{OpenMode, OsFileSystem};
use turborel::error::{Code, SqlError};
use turborel::value::Value;

use crate::common::{Kept, Scratch, after_crash, number, rows, small_pool};

/// The bytes of every file under `dir`, walked by the operating system,
/// each length read from the file itself.
fn walked(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else { return 0 };
    let mut total = 0;
    for entry in entries {
        let path = entry.unwrap().path();
        let meta = std::fs::metadata(&path).unwrap();
        total += if meta.is_dir() { walked(&path) } else { meta.len() };
    }
    total
}

/// A database with a small pool and short log segments, `given` set
/// before it opens, telling `kept`.
fn made(kept: &Kept, given: &[(&str, Value)]) -> Database {
    let db = Database::new();
    db.set_diagnostics(Box::new(kept.clone())).unwrap();
    small_pool(&db, 32);
    db.set_setting("LOG.SEGMENT_BYTES", &number(16 * 1024)).unwrap();
    for (name, value) in given {
        db.set_setting(name, value).unwrap();
    }
    db
}

/// `made`'s database opened in `dir`, as after a crash.
fn opened(dir: &Path, kept: &Kept, given: &[(&str, Value)]) -> Result<Database, SqlError> {
    let db = made(kept, given);
    db.open_files(&after_crash(), dir, &OpenOptions::default())?;
    Ok(db)
}

/// Defines APP.T and makes APP the owner.
fn define(db: &Database) {
    db.create_user("APP", b"").unwrap();
    db.set_owner("APP").unwrap();
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER, V CHAR(200))").unwrap();
}

/// Inserts rows `from` up to `to` into APP.T, committing every 200.
fn fill(db: &Database, from: i64, to: i64) {
    let s = db.session("APP");
    for k in from..to {
        s.run(&format!("INSERT INTO T VALUES ({k}, 'v{k}')")).unwrap();
        if k % 200 == 199 {
            s.commit().unwrap();
        }
    }
    s.commit().unwrap();
}

/// The refusals of scratch writes `kept` holds.
fn refusals(kept: &Kept) -> usize {
    kept.events().iter().filter(|e| matches!(e, Event::StorageBound { bound: StorageBound::Refused { .. } })).count()
}

/// Waits up to five seconds for `db` to have taken a checkpoint.
fn checkpointed(db: &Database) -> bool {
    for _ in 0..500 {
        if db.checkpoints_taken() > 0 {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    false
}

/// Verifies: [DESIGN] RULES.md D3420, D3926, a checkpoint due under
/// STORAGE.MAX_BYTES. With CHECKPOINT.AFTER_BYTES and AFTER_CHANGES far
/// off, a checkpoint comes due once the log and the side files are as much
/// as the room the limit still leaves free. Rows go in a batch at a time
/// until one is taken, more rows than the limit holds in all, so the room
/// runs out unless a checkpoint gives it back, and no insert is refused.
/// Regression test (R-TEST-7). No checkpoint came before
/// CHECKPOINT.AFTER_BYTES, a GiB, so under a smaller limit the log and the
/// side files grew to take it, and a recovery read the whole log again.
#[test]
fn a_checkpoint_comes_due_as_the_log_takes_the_room_left() {
    let scratch = Scratch::new("bounds-checkpoint");
    let dir = scratch.path("db");
    let max = 16_i64 << 20_i64;
    let kept = Kept::default();
    let db = opened(&dir, &kept, &[("STORAGE.MAX_BYTES", number(max))]).unwrap();
    define(&db);
    let (batch, most) = (5_000_i64, 100_000_i64);
    let mut filled = 0;
    while db.checkpoints_taken() == 0 && filled < most {
        fill(&db, filled, filled + batch);
        filled += batch;
    }
    assert!(checkpointed(&db), "a checkpoint is taken");
    assert!(db.bytes_on_disk().unwrap() <= u64::try_from(max).unwrap());
    assert_eq!(rows(&db.session("APP"), "SELECT COUNT(*) FROM T"), Ok(vec![filled.to_string()]));
    assert_eq!(refusals(&kept), 0);
}

/// Verifies: [DESIGN] RULES.md D3424, what a process killed left. A file
/// of `tmp/` of any name, and the files a state transfer staged in
/// `transfer/`, are removed as the next process opens the database, so
/// the count holds none of them. Regression test (R-TEST-7). Only files
/// named as spill files were removed, and `transfer/` was kept until the
/// next fetch began, counted against the limit meanwhile.
#[test]
fn files_a_killed_process_left_are_removed_as_the_next_opens() {
    let scratch = Scratch::new("bounds-left");
    let dir = scratch.path("db");
    let kept = Kept::default();
    let crashed = opened(&dir, &kept, &[]).unwrap();
    define(&crashed);
    fill(&crashed, 0, 100);
    std::fs::create_dir_all(dir.join("tmp")).unwrap();
    std::fs::write(dir.join("tmp").join("scratch-of-a-plug-in"), vec![1; 50_000]).unwrap();
    std::fs::create_dir_all(dir.join("transfer")).unwrap();
    for n in 0..3 {
        std::fs::write(dir.join("transfer").join(n.to_string()), vec![2; 100_000]).unwrap();
    }
    let db = opened(&dir, &kept, &[]).unwrap();
    assert_eq!(walked(&dir.join("tmp")), 0, "tmp/ emptied");
    assert_eq!(walked(&dir.join("transfer")), 0, "transfer/ emptied");
    assert_eq!(db.bytes_on_disk().unwrap(), walked(&dir), "and none of it counted");
    drop(crashed);
}

/// Verifies: [DESIGN] RULES.md D3422, a query's spill file under the
/// limit. A sort that spills past the room the limit leaves is refused
/// with SQLSTATE 53100, told once, and leaves the files within the limit
/// and `tmp/` empty. With the limit lifted it runs. Regression test
/// (R-TEST-7). Spill files were admitted by nothing, so they grew past
/// the limit.
#[test]
fn a_spill_past_the_limit_is_refused() {
    let scratch = Scratch::new("bounds-spill");
    let dir = scratch.path("db");
    let kept = Kept::default();
    let db = opened(&dir, &kept, &[("JOBS.POLICY", Value::Char("MANUAL".into()))]).unwrap();
    define(&db);
    fill(&db, 0, 3_000);
    db.checkpoint().unwrap();
    db.set_setting("MEMORY.WORK_BYTES", &number(65_536_i64)).unwrap();
    let s = db.session("APP");
    let space = db.space().unwrap();
    let max = space.used + space.reserve + 8192;
    db.set_setting("STORAGE.MAX_BYTES", &number(max)).unwrap();
    let e = rows(&s, "SELECT V, K FROM T ORDER BY V DESC").unwrap_err();
    assert_eq!(e, Code::Resources);
    assert_eq!(refusals(&kept), 1, "told");
    assert!(walked(&dir) <= max, "{} bytes, of {max}", walked(&dir));
    assert_eq!(walked(&dir.join("tmp")), 0, "the spill files removed");
    db.set_setting("STORAGE.MAX_BYTES", &number(0_i64)).unwrap();
    assert_eq!(rows(&s, "SELECT V, K FROM T ORDER BY V DESC").unwrap().len(), 3_000);
}

/// Verifies: [DESIGN] RULES.md D3422, a recovery's spill file under the
/// limit. A database killed after many changes since its checkpoint,
/// opened again under a limit that leaves no room for the changes its
/// recovery spills, is refused with SQLSTATE 53100 and tells why, its
/// files left within the limit. Opened with room, it recovers every row.
/// Regression test (R-TEST-7). Recovery spilled whatever it read, so a
/// node killed again and again grew `tmp/` past its limit as it opened.
#[test]
fn a_recovery_that_cannot_spill_within_the_limit_is_refused() {
    let scratch = Scratch::new("bounds-recovery");
    let dir = scratch.path("db");
    let kept = Kept::default();
    let crashed = opened(&dir, &kept, &[("JOBS.POLICY", Value::Char("MANUAL".into()))]).unwrap();
    define(&crashed);
    crashed.set_setting("MEMORY.WORK_BYTES", &number(65_536_i64)).unwrap();
    crashed.checkpoint().unwrap();
    fill(&crashed, 0, 4_000);
    let space = crashed.space().unwrap();
    let max = walked(&dir) + space.reserve + 65536;
    let given =
        [("STORAGE.MAX_BYTES", number(max)), ("MEMORY.WORK_BYTES", number(65_536_i64)), ("JOBS.POLICY", Value::Char("MANUAL".into()))];
    let Err(e) = opened(&dir, &kept, &given) else { panic!("refused") };
    assert_eq!((e.code, e.sqlstate().to_string()), (Code::Resources, "53100".to_owned()), "{e}");
    assert_eq!(refusals(&kept), 1, "told");
    assert!(walked(&dir) <= max, "{} bytes, of {max}", walked(&dir));
    let db = opened(&dir, &kept, &[]).unwrap();
    assert_eq!(rows(&db.session("APP"), "SELECT COUNT(*) FROM T"), Ok(vec!["4000".to_owned()]));
    drop(crashed);
}

/// Verifies: [DESIGN] RULES.md D3423, a state transfer's staged files.
/// Written through the database's staging file system, they count as they
/// are written and go from the count as they are removed, and a write
/// whose bytes, with the install's copy of all staged, would pass the room
/// is refused with SQLSTATE 53100 and told.
#[test]
fn staged_files_count_as_written_and_stay_within_the_limit() {
    let scratch = Scratch::new("bounds-staged");
    let dir = scratch.path("db");
    let kept = Kept::default();
    let db = opened(&dir, &kept, &[("JOBS.POLICY", Value::Char("MANUAL".into()))]).unwrap();
    define(&db);
    let staging = db.staging_file_system(Arc::new(OsFileSystem)).unwrap();
    staging.create_dir_all(&dir.join("transfer")).unwrap();
    let at = dir.join("transfer").join("0");
    let staged = staging.open(&at, OpenMode::CreateNew).unwrap();
    let before = db.bytes_on_disk().unwrap();
    staged.write_all_at(&[7; 4096], 0).unwrap();
    assert_eq!(db.bytes_on_disk().unwrap(), before + 4096, "counted as written");
    let space = db.space().unwrap();
    db.set_setting("STORAGE.MAX_BYTES", &number(space.used + space.reserve + 4096 * 3)).unwrap();
    staged.write_all_at(&[7; 4096], 4096).unwrap();
    let e = staged.write_all_at(&[7; 1], 8192).unwrap_err();
    assert_eq!((e.code, e.sqlstate().to_string()), (Code::Resources, "53100".to_owned()), "{e}");
    assert_eq!(refusals(&kept), 1, "told");
    drop(staged);
    staging.remove(&at).unwrap();
    assert_eq!(db.bytes_on_disk().unwrap(), before, "gone from the count as removed");
}
