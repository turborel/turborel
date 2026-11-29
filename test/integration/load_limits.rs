//! \[DESIGN\] A long load within the process's limits (RULES.md D1136 to
//! D1138). Checkpoints that come due as the log grows let it go, so its
//! segments, and their descriptors, do not pile up. The rows an execution
//! of a load is given are held, never spilled, so a batch larger than a
//! work area opens no spill file.

use std::path::Path;

use turborel::db::{Database, OpenOptions};
use turborel::params::Load;
use turborel::threads::JobPolicy;
use turborel::value::{Decimal, Value};

use crate::common::{Scratch, number, os};
use crate::faults::{FaultyFs, Op, Rule};

/// The segments of the log in `dir`.
fn segments(dir: &Path) -> usize {
    std::fs::read_dir(dir.join("log")).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().starts_with("segment")).count()
}

/// Whether `db`, its background work left to the program (JOBS.POLICY
/// MANUAL), takes a checkpoint as the work due now is done.
fn checkpointed(db: &Database) -> bool {
    db.run_due().unwrap();
    db.checkpoints_taken() > 0
}

/// Verifies: [DESIGN] RULES.md D1137. With CHECKPOINT.AFTER_CHANGES far
/// off and nothing written to the side file, CHECKPOINT.AFTER_BYTES
/// written to the log bring a checkpoint, which lets the log's segments
/// go; with neither due, none is taken and the segments stay.
#[test]
fn a_log_grown_past_after_bytes_brings_a_checkpoint() {
    let scratch = Scratch::new("load-limits-log");
    for (bytes, due) in [(256 * 1024, true), (i64::MAX, false)] {
        let dir = scratch.path(&format!("db-{due}"));
        let db = Database::new();
        db.set_setting("LOG.SEGMENT_BYTES", &number(16 * 1024)).unwrap();
        db.open_files(&os(), &dir, &OpenOptions::default()).unwrap();
        db.set_job_policy(JobPolicy::Manual).unwrap();
        db.set_setting("CHECKPOINT.AFTER_CHANGES", &number(i64::MAX)).unwrap();
        db.set_setting("CHECKPOINT.AFTER_BYTES", &number(bytes)).unwrap();
        db.schema("CREATE SCHEMA AUTHORIZATION W CREATE TABLE W (S CHAR(240))").unwrap();
        let s = db.session("W");
        // About 4 MB of log, in 40 transactions.
        for n in 0..8_000 {
            s.run(&format!("INSERT INTO W VALUES ('{n:x>240}')")).unwrap();
            if n % 200 == 199 {
                s.commit().unwrap();
            }
        }
        assert_eq!(checkpointed(&db), due, "after bytes {bytes}");
        let kept = segments(&dir);
        assert!(if due { kept < 40 } else { kept > 100 }, "after bytes {bytes}: {kept} segments");
        drop(s);
        db.close().unwrap();
    }
}

/// Verifies: [DESIGN] RULES.md D1137, D1231. A log a plug-in keeps, whose
/// positions number its records, not its bytes, counts its records' bytes
/// toward CHECKPOINT.AFTER_BYTES as the built-in log does. About 4 MB of
/// records in 8,000 positions bring a checkpoint after 256 KB, and none
/// when the bytes never come due.
#[test]
fn a_plugin_log_grown_past_after_bytes_brings_a_checkpoint() {
    let scratch = Scratch::new("load-limits-held-log");
    for (bytes, due) in [(256 * 1024, true), (i64::MAX, false)] {
        let db = Database::new();
        db.set_log_storage(Box::new(crate::contracts::HeldLogs::default())).unwrap();
        db.open_files(&os(), &scratch.path(&format!("db-{due}")), &OpenOptions::default()).unwrap();
        db.set_job_policy(JobPolicy::Manual).unwrap();
        db.set_setting("CHECKPOINT.AFTER_CHANGES", &number(i64::MAX)).unwrap();
        db.set_setting("CHECKPOINT.AFTER_BYTES", &number(bytes)).unwrap();
        db.schema("CREATE SCHEMA AUTHORIZATION W CREATE TABLE W (S CHAR(240))").unwrap();
        let s = db.session("W");
        for n in 0..8_000 {
            s.run(&format!("INSERT INTO W VALUES ('{n:x>240}')")).unwrap();
            if n % 200 == 199 {
                s.commit().unwrap();
            }
        }
        assert_eq!(checkpointed(&db), due, "after bytes {bytes}");
        drop(s);
        db.close().unwrap();
    }
}

/// Verifies: [DESIGN] RULES.md D1138. An execution of a load given rows
/// of more bytes than any work area holds, MEMORY.WORK_BYTES set low,
/// inserts them all and opens no spill file, of each store.
#[test]
fn a_load_batch_past_work_memory_opens_no_spill_file() {
    for using in ["", "USING columnstore"] {
        let scratch = Scratch::new("load-limits-spill");
        let (fs, faults) = FaultyFs::with_faults();
        let db = Database::new();
        db.open_files(&fs, &scratch.path("db"), &OpenOptions::default()).unwrap();
        db.set_setting("MEMORY.WORK_BYTES", &number(64 * 1024)).unwrap();
        db.schema(&format!("CREATE SCHEMA AUTHORIZATION S CREATE TABLE T (K INTEGER, S CHAR(500)) {using}")).unwrap();
        faults.inject(Rule::fail(Op::Open).on(".spill"));
        let s = db.session("S");
        let p = s.prepare("INSERT INTO T (K, S) VALUES (?, ?)").unwrap();
        // About 6 MB of rows, more than any work area holds.
        let rows: Vec<Vec<Value>> =
            (0..12_000_i64).map(|k| vec![Value::Exact(Decimal::new(i128::from(k), 0)), Value::Char(format!("{k:y>500}").into())]).collect();
        s.execute_prepared_rows(&p, &rows, Load::Ending).unwrap();
        s.commit().unwrap();
        assert_eq!(crate::common::count(&s, "SELECT K FROM T"), 12_000, "{using}");
        assert_eq!(faults.injected(), 0, "{using}: no spill file opened");
        drop(s);
    }
}
