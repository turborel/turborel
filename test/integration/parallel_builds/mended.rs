//! Recovery's mending of the indexes reopened, on the database's workers
//! (RULES.md D1497). Each built-in method's index, reopened as its
//! checkpoint left it, is mended on four threads and on one to the same
//! entries, answering as it answered before the crash.

use std::path::Path;

use super::cases::{Case, ROWS, cases};
use super::{RECALL_FALL, WORKERS, alike, answers, create, held, number, readied, recall};
use crate::common::{Scratch, after_crash, exec};
use turborel::db::{Database, OpenOptions, Opened};

/// The database of files in `dir`, its builds and mending on up to
/// `workers` threads, the setting made before it opens and again after.
fn on_files(dir: &Path, workers: i128) -> (Database, Opened) {
    let db = Database::new();
    db.set_job_policy(turborel::threads::JobPolicy::Manual).unwrap();
    db.set_setting("EXECUTOR.WORKERS", &number(workers)).unwrap();
    let opened = db.open_files(&after_crash(), dir, &OpenOptions::default()).unwrap();
    readied(&db, workers);
    db.set_setting("EXECUTOR.WORKERS", &number(workers)).unwrap();
    (db, opened)
}

/// `case`'s table of half its rows in a database of files in `dir`, its
/// index made and checkpointed; then the other half inserted and some rows
/// updated twice, committed, and the database opened again as after a
/// crash, mending on up to `workers` threads. It is written on one thread,
/// so the pages of two such databases are alike and so are the leaves
/// their entries' hints name (RULES.md D500). What the index answered
/// before the crash, and the database recovered.
fn mended(case: &Case, dir: &Path, workers: i128) -> (Vec<String>, Database) {
    let half = ROWS >> 1_u32;
    let (crashed, _) = on_files(dir, 1);
    (case.define)(&crashed);
    let s = crashed.session("S");
    case.insert(&s, 0..half);
    s.commit().unwrap();
    create(case, &s);
    crashed.checkpoint().unwrap();
    case.insert(&s, half..ROWS);
    for _ in 0..2 {
        exec(&s, &format!("UPDATE {} SET N = N WHERE N < 100 OR N >= {}", case.table, ROWS - 100)).unwrap();
    }
    s.commit().unwrap();
    let before = answers(case, (&crashed, &s), case.exact);
    readied(&crashed, workers);
    crashed.set_setting("EXECUTOR.WORKERS", &number(workers)).unwrap();
    drop((s, crashed));
    let (db, opened) = on_files(dir, workers);
    assert!(matches!(opened, Opened::Recovered(report) if report.redone > 0), "{}: {opened:?}", case.method);
    (before, db)
}

/// Verifies: [DESIGN] RULES.md D1497, D1529. Recovery mends each built-in
/// method's index, reopened as its checkpoint left it, for the rows
/// written and updated after it, on four threads and on one. The two hold
/// the same, record by record or row and vector by row and vector, each
/// structure sound, and answer as the index answered before the crash. An
/// approximate index mended on four threads finds the nearest rows no
/// worse but by `RECALL_FALL` than the one mended on one.
#[test]
fn recovery_mends_each_index_on_many_threads_as_on_one() {
    for case in cases() {
        let scratch = Scratch::new(&format!("parallel-builds-mended-{}", case.method.replace(' ', "-")));
        let (before, many) = mended(&case, &scratch.path("many"), WORKERS);
        let (_, alone) = mended(&case, &scratch.path("alone"), 1);
        let by_many = held(&case, &many);
        alike(&case, &held(&case, &alone), &by_many);
        assert_eq!(answers(&case, (&many, &many.session("S")), case.exact), before, "{}: as before the crash", case.method);
        if !case.exact {
            let (by_one, by_four) = (recall(&case, &alone.session("S")), recall(&case, &many.session("S")));
            assert!(by_four >= by_one - RECALL_FALL, "{}: recall {by_four} mended on four threads, {by_one} on one", case.method);
        }
    }
}
