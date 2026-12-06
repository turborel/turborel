//! Crashes at random points of a database's run, a checkpoint failed at
//! one of its steps or none taken, with a transaction open across it that
//! updated and deleted rows, and one rolled back. After each recovery every
//! index holds exactly the entries of its table's rows (RULES.md D25,
//! D590, D1497).

use std::path::Path;
use std::sync::Arc;

use turborel::db::{Database, OpenOptions, Opened, Session};
use turborel::disk::io::FileSystem;

use crate::common::{Rng, Scratch, after_crash, number, small_pool, sorted};
use crate::faults::{FaultyFs, Op, Rule};

/// Rows of the table each run starts with.
const ROWS: u64 = 120;

/// Runs, each crashed once.
const RUNS: u64 = 200;

/// The indexes checked against the table.
const INDEXES: [&str; 2] = ["T_V", "T_W"];

/// The steps of a checkpoint a fault fails, as `a_crash_at_each_step_of_a_checkpoint_recovers` names them.
const STEPS: [(Op, &str); 8] = [
    (Op::Write, "shadow"),
    (Op::Sync, "shadow"),
    (Op::Write, "/data"),
    (Op::SetSize, "/data"),
    (Op::Sync, "/data"),
    (Op::Remove, "shadow"),
    (Op::Write, "catalog"),
    (Op::Sync, "catalog"),
];

/// The database in `dir` of `fs`, its pool small so pages are written back
/// as it runs, no checkpoint taken but those asked for.
fn opened(fs: &Arc<dyn FileSystem>, dir: &Path) -> (Database, Opened) {
    let db = Database::new();
    small_pool(&db, 24);
    let opened = db.open_files(fs, dir, &OpenOptions::default()).unwrap();
    db.set_setting("CHECKPOINT.AFTER_CHANGES", &number(i64::MAX)).unwrap();
    db.set_setting("CHECKPOINT.AFTER_BYTES", &number(i64::MAX)).unwrap();
    db.set_setting("CHECKPOINT.AFTER_MS", &number(0)).unwrap();
    (db, opened)
}

/// The rows below this the open transaction changes, and no other.
const HELD: u64 = 20;

/// A change through `s` of a row of T from `from` on, as `rng` picks: an
/// update of its value, of its number, or both, a delete, or an insert of
/// row `next`.
fn change(s: &Session, rng: &mut Rng, (from, next): (u64, &mut u64)) {
    let k = from + u64::try_from(rng.below(usize::try_from(*next - from).unwrap())).unwrap();
    let (v, w) = (rng.below(9), rng.below(5));
    let sql = match rng.below(5) {
        0 => format!("UPDATE T SET V = 'v{v}' WHERE K = {k}"),
        1 => format!("UPDATE T SET W = {w} WHERE K = {k}"),
        2 => format!("UPDATE T SET V = 'u{v}', W = {w} WHERE K = {k}"),
        3 => format!("DELETE FROM T WHERE K = {k}"),
        _ => {
            *next += 1;
            format!("INSERT INTO T VALUES ({}, 'n{v}', {w})", *next - 1)
        }
    };
    s.run(&sql).unwrap();
}

/// A few changes through `s`, committed, and one more rolled back.
fn committed(s: &Session, rng: &mut Rng, next: &mut u64) {
    for _ in 0..=rng.below(6) {
        change(s, rng, (HELD, next));
        s.commit().unwrap();
    }
    change(s, rng, (HELD, next));
    change(s, rng, (HELD, next));
    s.rollback().unwrap();
}

/// Updates and deletes through `open`, left open, of the rows below `HELD`.
fn held_open(open: &Session, rng: &mut Rng) {
    for _ in 0..3 {
        let (k, v) = (rng.below(usize::try_from(HELD).unwrap()), rng.below(9));
        let sql =
            if rng.chance(30) { format!("DELETE FROM T WHERE K = {k}") } else { format!("UPDATE T SET V = 'o{v}', W = {v} WHERE K = {k}") };
        open.run(&sql).unwrap();
    }
}

/// One run from `seed`, crashed as `rng` picks, then recovered and checked.
fn run(scratch: &Scratch, seed: u64) {
    let dir = scratch.path(&format!("db{seed}"));
    let mut rng = Rng::new(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    let (fs, faults) = FaultyFs::with_faults();
    let (db, _) = opened(&fs, &dir);
    db.schema("CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL UNIQUE, V CHAR(12) NOT NULL, W INTEGER NOT NULL)")
        .unwrap();
    db.create_index("T_V", "APP.T", &["V"], "btree").unwrap();
    db.create_index("T_W", "APP.T", &["W"], "hash").unwrap();
    let (s, open) = (db.session("APP"), db.session("APP"));
    for k in 0..ROWS {
        s.run(&format!("INSERT INTO T VALUES ({k}, 'v{}', {})", k % 7, k % 5)).unwrap();
    }
    s.commit().unwrap();
    db.checkpoint().unwrap();
    let mut next = ROWS;
    committed(&s, &mut rng, &mut next);
    held_open(&open, &mut rng);
    if rng.chance(50) {
        db.checkpoint().unwrap();
    }
    committed(&s, &mut rng, &mut next);
    held_open(&open, &mut rng);
    // Read before the last checkpoint, which a fault may fail.
    let expected = sorted(&s, "SELECT K, V, W FROM T");
    checkpoint(&db, &faults, &mut rng);
    drop((s, db));
    let (db, recovered) = opened(&after_crash(), &dir);
    assert!(matches!(recovered, Opened::Recovered(_) | Opened::Reopened), "run {seed}: {recovered:?}");
    assert_eq!(sorted(&db.session("APP"), "SELECT K, V, W FROM T"), expected, "run {seed}");
    for name in INDEXES {
        let checked = db.index_consistency(name).unwrap();
        assert!(checked.whole(), "run {seed}: {name} {checked:?}");
    }
    drop((open, db));
}

/// Verifies: [DESIGN] RULES.md D25, D590, D1497. A database crashed at a
/// random point, a checkpoint failed at a random step or taken whole or
/// none, after changes committed and one rolled back, with a transaction
/// open across its checkpoints that updated and deleted rows. Recovery
/// gives the rows committed, and each index holds exactly the entries of
/// its table's rows, none stale and none missing, over 200 runs.
#[test]
fn every_index_holds_its_tables_rows_after_a_crash_at_random() {
    let scratch = Scratch::new("crash-loop");
    for seed in 1..=RUNS {
        run(&scratch, seed);
    }
}

/// A checkpoint of `db`, as `rng` picks: none, one that succeeds, or one a
/// fault on `faults` fails at one of its steps.
fn checkpoint(db: &Database, faults: &crate::faults::Faults, rng: &mut Rng) {
    match rng.below(4) {
        0 => {}
        1 => db.checkpoint().unwrap(),
        _ => {
            let (op, part) = STEPS[rng.below(STEPS.len())];
            faults.inject(Rule::fail(op).on(part).after(rng.below(13)).times(1));
            let taken = db.checkpoint();
            assert!(taken.is_ok() || faults.injected() > 0, "{taken:?}");
            faults.clear();
        }
    }
}
