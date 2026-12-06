//! Checkpoints that capture pages copy on write (RULES.md D25, D590). A
//! crash at each step of one taken while writers run, the walk of the
//! pages it owes among them, recovers exactly what was committed.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use turborel::db::{Database, OpenOptions, Opened};
use turborel::error::Code;

use crate::common::{Scratch, after_crash, number, rows, small_pool, sorted};
use crate::faults::{FaultyFs, Op, Rule};

mod crash_loop;
mod period;

/// Rows of the table each run starts with.
const ROWS: u32 = 400;

/// A database in `dir` of `fs`, its pool small so pages are written back
/// as it runs, no checkpoint due but those asked for. If `made`, it is
/// given table T of `ROWS` rows, with an index on V, and a checkpoint.
fn opened(fs: &Arc<dyn turborel::disk::io::FileSystem>, dir: &std::path::Path, made: bool) -> Database {
    let db = Database::new();
    small_pool(&db, 24);
    db.open_files(fs, dir, &OpenOptions::default()).unwrap();
    db.set_setting("CHECKPOINT.AFTER_CHANGES", &number(i64::MAX)).unwrap();
    db.set_setting("CHECKPOINT.AFTER_BYTES", &number(i64::MAX)).unwrap();
    db.set_setting("CHECKPOINT.AFTER_MS", &number(0)).unwrap();
    if made {
        db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL UNIQUE, V CHAR(12))").unwrap();
        db.create_index("T_V", "APP.T", &["V"], "btree").unwrap();
        let s = db.session("APP");
        for k in 0..ROWS {
            s.run(&format!("INSERT INTO T VALUES ({k}, 'v{}')", k % 7)).unwrap();
        }
        s.commit().unwrap();
        db.checkpoint().unwrap();
    }
    db
}

/// Writers changing T until `stop`, by updates of the rows there and
/// inserts of new ones, some rolled back. A statement failed by a fault is
/// rolled back and the writer goes on.
fn writers(db: &Database, stop: &Arc<AtomicBool>) -> Vec<thread::JoinHandle<()>> {
    (0..2_u32)
        .map(|w| {
            let (db, stop) = (db.clone(), Arc::clone(stop));
            thread::spawn(move || {
                let s = db.session("APP");
                let mut n = 0_u32;
                while !stop.load(Ordering::Acquire) {
                    let k = (n * 37 + w * 11) % ROWS;
                    let changed = s
                        .run(&format!("UPDATE T SET V = 'w{w}n{}' WHERE K = {k}", n % 100))
                        .and_then(|_| s.run(&format!("INSERT INTO T VALUES ({}, 'i{w}')", 10_000 + w * 100_000 + n)));
                    let ended = if changed.is_ok() && n % 5 != 4 { s.commit() } else { s.rollback() };
                    if ended.is_err() {
                        // A fault may fail this rollback too, and the writer goes on either way.
                        let _ = s.rollback();
                    }
                    n += 1;
                }
            })
        })
        .collect()
}

/// Readers of T until `stop`, by the key and by the index. Their misses,
/// which a checkpoint's shut does not hold, evict pages as it notes them.
fn readers(db: &Database, stop: &Arc<AtomicBool>) -> Vec<thread::JoinHandle<()>> {
    (0..2_u32)
        .map(|r| {
            let (db, stop) = (db.clone(), Arc::clone(stop));
            thread::spawn(move || {
                let s = db.session("APP");
                while !stop.load(Ordering::Acquire) {
                    let query = if r == 0 { "SELECT COUNT(*) FROM T WHERE K >= 0" } else { "SELECT COUNT(*) FROM T WHERE V >= ''" };
                    // The readers are there to evict pages, so what they read is not checked.
                    let _ = s.run(query);
                    let _ = s.commit();
                }
            })
        })
        .collect()
}

/// The table as a query by the key and one by the index read it.
fn contents(db: &Database) -> (Vec<String>, Vec<String>) {
    let s = db.session("APP");
    (sorted(&s, "SELECT K, V FROM T"), sorted(&s, "SELECT V, COUNT(*) FROM T WHERE V >= '' GROUP BY V"))
}

/// The table as `contents` reads it, or why it could not be read.
fn read(db: &Database) -> Result<(Vec<String>, Vec<String>), Code> {
    let s = db.session("APP");
    let sorted = |sql: &str| {
        rows(&s, sql).map(|mut found| {
            found.sort();
            found
        })
    };
    Ok((sorted("SELECT K, V FROM T")?, sorted("SELECT V, COUNT(*) FROM T WHERE V >= '' GROUP BY V")?))
}

/// Checks the table of `db` whole, as run `n` recovered it. Every row it
/// began with is there, no key is there twice, and the index gives each
/// value as many times as the rows hold it.
fn assert_whole(db: &Database, n: usize) {
    let (by_key, by_index) = contents(db);
    let mut keys: Vec<u32> = by_key.iter().map(|row| row.split(',').next().unwrap().trim().parse().unwrap()).collect();
    keys.sort_unstable();
    keys.dedup();
    assert_eq!(keys.len(), by_key.len(), "run {n}: a key twice");
    assert!((0..ROWS).all(|k| keys.binary_search(&k).is_ok()), "run {n}: a row it began with gone");
    let mut counted = std::collections::BTreeMap::<&str, u32>::new();
    for row in &by_key {
        *counted.entry(row.split_once(',').unwrap().1).or_default() += 1;
    }
    let mut derived: Vec<String> = counted.iter().map(|(value, count)| format!("{value},{count}")).collect();
    derived.sort();
    assert_eq!(by_index, derived, "run {n}: the index and the rows");
}

/// One run, the database changed throughout, then a checkpoint taken
/// while writers run, `rule` failing one step of it or of a write back,
/// then a crash. Gives whether the rule fired.
fn run(scratch: &Scratch, n: usize, rule: Rule) -> bool {
    let dir = scratch.path(&format!("db{n}"));
    let (fs, faults) = FaultyFs::with_faults();
    let db = opened(&fs, &dir, true);
    db.session("APP").run("UPDATE T SET V = 'all'").unwrap();
    db.session("APP").commit().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let running = writers(&db, &stop);
    faults.inject(rule);
    // The rule may fail the checkpoint, which is what the run tries. One
    // that fired no fault succeeds, and a failure is the fault's.
    let checkpointed = db.checkpoint().map_err(|e| e.code);
    stop.store(true, Ordering::Release);
    for w in running {
        w.join().unwrap();
    }
    let fired = faults.injected() > 0;
    assert!(matches!(checkpointed, Ok(()) | Err(Code::Io)), "run {n}: {checkpointed:?}");
    assert!(fired || checkpointed.is_ok(), "run {n}: failed with no fault");
    faults.clear();
    let live = read(&db);
    drop(db);
    let db = opened(&after_crash(), &dir, false);
    match live {
        Ok(expected) => assert_eq!(contents(&db), expected, "run {n}"),
        // A writer's write back the fault failed, to the side file writes
        // go to, leaves that file taking no appends until it is opened
        // again, and an undo then damages T (D19). So the database refuses
        // T until it is opened again, and what recovery gives is checked
        // whole, as no reader could see what was committed.
        Err(code) => {
            assert!(fired && matches!(code, Code::Io | Code::Damaged), "run {n}: {code:?}");
            assert_whole(&db, n);
        }
    }
    fired
}

/// Verifies: [DESIGN] RULES.md D25, D590, a crash at each step of a
/// checkpoint taken while writers run. The steps are as its pages are
/// captured, writers copying pages it owes and evictions capturing them,
/// before its batch is committed, as the batch's side file is written,
/// synced, ended by its commit block and synced again, as the file is
/// written, cut, grown and synced, as the side file is removed, and as the
/// image is recorded. Each step fails in turn, at its first operation and
/// later ones, then the database crashes. Recovery gives exactly the rows
/// committed, by the key and by the index, the image recorded or not. A
/// fault on a side file may fail a writer's write back instead, which
/// stops the database taking more, and recovery then gives a table whole.
///
/// Regression test (R-TEST-7): a fault meant for the data file's own
/// writes matched a writer's write back to its side file, `data.shadow1`,
/// under load. The database then refused T, as it should, and the test
/// failed reading it before the crash.
#[test]
fn a_crash_at_each_step_of_a_checkpoint_recovers() {
    let scratch = Scratch::new("checkpoint-phases");
    let steps = [(Op::Write, "shadow"), (Op::Sync, "shadow"), (Op::Write, "/data"), (Op::SetSize, "/data"), (Op::Sync, "/data")];
    let more = [(Op::Remove, "shadow"), (Op::Write, "catalog"), (Op::Sync, "catalog")];
    let mut n = 0;
    for (op, part) in steps.into_iter().chain(more) {
        for after in [0, 1, 3, 12, 48] {
            n += 1;
            let rule = Rule::fail(op).on(part).after(after).times(1);
            // The data file's own operations, not those of its side files,
            // which writers write back to.
            let rule = if part == "/data" { rule.except(".shadow") } else { rule };
            if !run(&scratch, n, rule) {
                break;
            }
        }
    }
    assert!(n >= 16, "steps failed: {n}");
}

/// Verifies: [DESIGN] RULES.md D590, checkpoints taken one after another
/// while writers and readers run, readers evicting pages as each
/// checkpoint notes them, then a crash. Each checkpoint is taken, each
/// image whole, and the last recovered from with its log, the rows
/// committed all there and no other.
#[test]
fn checkpoints_while_writers_run_capture_whole_images() {
    let scratch = Scratch::new("checkpoint-images");
    let dir = scratch.path("db");
    let db = opened(&after_crash(), &dir, true);
    let stop = Arc::new(AtomicBool::new(false));
    let running: Vec<_> = writers(&db, &stop).into_iter().chain(readers(&db, &stop)).collect();
    for _ in 0..40 {
        db.checkpoint().unwrap();
    }
    stop.store(true, Ordering::Release);
    for w in running {
        w.join().unwrap();
    }
    let expected = contents(&db);
    drop(db);
    let db = Database::new();
    small_pool(&db, 24);
    let opened = db.open_files(&after_crash(), &dir, &OpenOptions::default()).unwrap();
    assert!(matches!(opened, Opened::Recovered(_)), "{opened:?}");
    assert_eq!(contents(&db), expected);
}
