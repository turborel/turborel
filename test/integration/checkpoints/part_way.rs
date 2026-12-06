//! A checkpoint that fails part way (RULES.md D25, D4040).

use turborel::db::{Database, OpenOptions, Opened};
use turborel::error::Code;

use super::{define, due, open};
use crate::common::{Scratch, rows, small_pool, sorted};

/// Verifies: [DESIGN] RULES.md D25, D4040, a checkpoint that fails part
/// way. One whose image cannot be recorded, its tables prepared, has its
/// image recorded and its tables committed by the next. One whose sealed
/// batch cannot be committed, its image recorded, has it committed by the
/// next. One whose tables cannot be prepared leaves its batch waiting, and
/// no checkpoint is taken until the database is opened again. Either way,
/// after a crash, the committed rows are all there.
#[test]
fn a_checkpoint_failing_part_way_loses_nothing() {
    let scratch = Scratch::new("checkpoint-failing");
    let dir = scratch.path("db");
    let (fs, faults) = crate::faults::FaultyFs::with_faults();
    let crashed = Database::new();
    small_pool(&crashed, 32);
    crashed.open_files(&fs, &dir, &OpenOptions::default()).unwrap();
    due(&crashed, i64::MAX, i64::MAX);
    define(&crashed);
    let s = crashed.session("APP");
    s.run("UPDATE T SET V = 'one' WHERE K < 100").unwrap();
    s.commit().unwrap();
    faults.inject(crate::faults::Rule::fail(crate::faults::Op::Write).on("catalog"));
    assert_eq!(crashed.checkpoint().err().map(|e| e.code), Some(Code::Io), "the image cannot be recorded");
    faults.clear();
    s.run("UPDATE T SET V = 'two' WHERE K >= 100 AND K < 200").unwrap();
    s.commit().unwrap();
    // The image recorded is the batch's commit, and its copy into the data file is what fails.
    faults.inject(crate::faults::Rule::fail(crate::faults::Op::Sync).on("/data"));
    assert_eq!(crashed.checkpoint().err().map(|e| e.code), Some(Code::Io), "the sealed batch cannot be committed");
    faults.clear();
    s.run("UPDATE T SET V = 'three' WHERE K >= 200 AND K < 300").unwrap();
    s.commit().unwrap();
    crashed.checkpoint().unwrap();
    faults.inject(crate::faults::Rule::fail(crate::faults::Op::Sync).on("shadow"));
    s.run("UPDATE T SET V = 'four' WHERE K >= 300 AND K < 400").unwrap();
    s.commit().unwrap();
    assert_eq!(crashed.checkpoint().err().map(|e| e.code), Some(Code::Io), "the tables cannot be prepared");
    faults.clear();
    let waits = crashed.checkpoint().unwrap_err();
    assert!(
        waits.code == Code::Io && waits.msg.contains("its image not recorded, so it waits"),
        "the batch waits for an opening: {waits:?}"
    );
    s.run("DELETE FROM T WHERE K >= 900").unwrap();
    s.commit().unwrap();
    let expected = sorted(&crashed.session("APP"), "SELECT V, COUNT(*) FROM T GROUP BY V");
    let (db, opened) = open(&dir, i64::MAX);
    assert!(matches!(opened, Opened::Recovered(_)), "{opened:?}");
    assert_eq!(sorted(&db.session("APP"), "SELECT V, COUNT(*) FROM T GROUP BY V"), expected);
    assert_eq!(rows(&db.session("APP"), "SELECT COUNT(*) FROM T"), Ok(vec!["900".into()]));
    drop((db, s, crashed));
}
