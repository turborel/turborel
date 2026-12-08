//! \[EXTENSION\] Keys handed from range to range (RULES.md D3789 to D3793,
//! D4190). Four ranges are databases of this process, each given its own
//! ranges' view (`turborel_test_support::spans`), so each writer reaches
//! every other. Range 1 is made a range of every key, then split, its
//! boundaries moved and ranges merged, by the statements, run on range
//! 1's node whichever range gives the keys.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;

use turborel::db::Database;
use turborel::error::Code;
use turborel::log::{Log, MemoryLog};
use turborel::span::Ranger;
use turborel::span::bounds::State;
use turborel_test_support::spans::LocalRanges;

use crate::common::{exec, rows};

mod joined;
mod refused;

/// The schema of T.
const SCHEMA: &str = "CREATE SCHEMA AUTHORIZATION APP CREATE TABLE T (K INTEGER NOT NULL PRIMARY KEY, V INTEGER)";

/// The rows of T range 1 holds at first, each of V 100.
const ROWS: i64 = 200;

/// `count` ranges, each writer reaching every other, range 1's holding T
/// with `ROWS` rows, owned by OPS and given every key; the rest made new.
fn ranges(count: u64) -> (Vec<Database>, Vec<Arc<LocalRanges>>) {
    ranges_over((0..count).map(|_| Arc::new(MemoryLog::new()) as Arc<dyn Log>).collect())
}

/// `ranges` of as many ranges as `logs`, each logging to its own.
fn ranges_over(logs: Vec<Arc<dyn Log>>) -> (Vec<Database>, Vec<Arc<LocalRanges>>) {
    let count = u64::try_from(logs.len()).unwrap();
    let dbs: Vec<Database> = logs
        .into_iter()
        .map(|log| {
            let db = Database::new();
            db.set_log(log).unwrap();
            db
        })
        .collect();
    let views: Vec<Arc<LocalRanges>> = (1..=count).map(LocalRanges::new).collect();
    for (at, view) in views.iter().enumerate() {
        for (other, db) in dbs.iter().enumerate() {
            if other != at {
                view.hold(u64::try_from(other).unwrap() + 1, db);
            }
        }
        let given: Arc<dyn Ranger> = Arc::<LocalRanges>::clone(view);
        dbs[at].set_ranger(Some(given)).unwrap();
    }
    dbs[0].create_user("OPS", b"verifier").unwrap();
    dbs[0].schema(SCHEMA).unwrap();
    let s = dbs[0].session("APP");
    let values: Vec<String> = (0..ROWS).map(|k| format!("({k}, 100)")).collect();
    exec(&s, &format!("INSERT INTO T VALUES {}", values.join(", "))).unwrap();
    s.commit().unwrap();
    exec(&dbs[0].session("OPS"), "ALTER RANGE 1 BOUND").unwrap();
    (dbs, views)
}

/// The keys of T's rows `db` holds itself, read with its ranger let go a
/// moment, so it reads its own rows alone.
fn held(db: &Database) -> Vec<i64> {
    let ranger = db.ranger();
    db.set_ranger(None).unwrap();
    let keys = rows(&db.session("APP"), "SELECT K FROM T ORDER BY K").unwrap_or_default();
    db.set_ranger(ranger).unwrap();
    keys.iter().map(|k| k.parse().unwrap()).collect()
}

/// The keys from `low` below `high`.
fn keys(low: i64, high: i64) -> Vec<i64> {
    (low..high).collect()
}

/// Runs `sql` as OPS on `db`.
fn run(db: &Database, sql: &str) -> Result<(), Code> {
    exec(&db.session("OPS"), sql).map(drop)
}

/// Runs `sql` as OPS on `db`, which must succeed.
fn ran(db: &Database, sql: &str) {
    if let Err(e) = db.session("OPS").run(sql) {
        panic!("{sql}: {e}");
    }
}

/// Verifies: [EXTENSION] RULES.md D3790, D3791, D3793, D3789. A split
/// gives the keys from its key up to a range made new, which takes range
/// 1's catalog; a boundary moved up, down, and onto a third range's keys
/// moves the rows between with it; a merge gives every key to the range
/// next below, which is then forwarded to. Each range holds the rows of
/// its keys alone, and a read on range 1's node sees every row once.
#[test]
fn splits_moves_and_merges_hand_rows_over() {
    let (dbs, _views) = ranges(3);
    ran(&dbs[0], "ALTER RANGE 1 SPLIT AT APP.T (100) INTO RANGE 2");
    assert_eq!((held(&dbs[0]), held(&dbs[1])), (keys(0, 100), keys(100, ROWS)));
    ran(&dbs[0], "ALTER RANGE 2 SPLIT AT APP.T (150) INTO RANGE 3");
    ran(&dbs[0], "ALTER RANGE 2 MOVE BOUNDARY TO APP.T (120)");
    assert_eq!((held(&dbs[1]), held(&dbs[2])), (keys(100, 120), keys(120, ROWS)));
    ran(&dbs[0], "ALTER RANGE 1 MOVE BOUNDARY TO APP.T (110)");
    ran(&dbs[0], "ALTER RANGE 3 MOVE BOUNDARY TO APP.T (115)");
    assert_eq!([held(&dbs[0]), held(&dbs[1]), held(&dbs[2])], [keys(0, 110), keys(110, 115), keys(115, ROWS)]);
    ran(&dbs[0], "ALTER RANGE 2 MERGE INTO RANGE 1");
    assert_eq!((held(&dbs[0]), held(&dbs[1])), (keys(0, 115), Vec::new()));
    assert_eq!(dbs[1].span_bounds().map(|b| (b.state, b.peer)), Some((State::Forwarded, 1)));
    assert_eq!(dbs[0].span_bounds().map(|b| b.above), Some(3));
    assert_eq!(dbs[2].span_bounds().map(|b| b.below), Some(1));
    let all = rows(&dbs[0].session("APP"), "SELECT COUNT(*), COUNT(DISTINCT K), SUM(V) FROM T").unwrap();
    assert_eq!(all, [format!("{ROWS},{ROWS},{}", ROWS * 100)]);
}

/// Verifies: [EXTENSION] RULES.md D3790, D3793. A split at a key the
/// range does not hold past its least, a merge into a range not next to
/// it, a hand-off by a user neither the owner nor an operator, and BOUND
/// of a range with bounds are each refused, nothing moved.
#[test]
fn a_hand_off_that_breaks_the_chain_is_refused() {
    let (dbs, _views) = ranges(3);
    assert_eq!(run(&dbs[0], "ALTER RANGE 1 SPLIT AT APP.T (100) INTO RANGE 1"), Err(Code::Unsupported));
    ran(&dbs[0], "ALTER RANGE 1 SPLIT AT APP.T (100) INTO RANGE 2");
    assert_eq!(run(&dbs[0], "ALTER RANGE 2 SPLIT AT APP.T (50) INTO RANGE 3"), Err(Code::Unsupported));
    assert_eq!(run(&dbs[0], "ALTER RANGE 1 BOUND"), Err(Code::Unsupported));
    assert_eq!(exec(&dbs[0].session("APP"), "ALTER RANGE 1 MERGE INTO RANGE 2").err(), Some(Code::Privilege));
    ran(&dbs[0], "ALTER RANGE 2 SPLIT AT APP.T (150) INTO RANGE 3");
    assert_eq!(run(&dbs[0], "ALTER RANGE 1 MERGE INTO RANGE 3"), Err(Code::Unsupported));
    assert_eq!([held(&dbs[0]), held(&dbs[1]), held(&dbs[2])], [keys(0, 100), keys(100, 150), keys(150, ROWS)]);
}

/// Verifies: [EXTENSION] RULES.md D3789, D3790. Transfers between accounts
/// run on range 1's node on two threads while range 1 is split, its
/// boundaries moved and its ranges merged back, three times over, each
/// into ranges made new. A transfer refused while a hand-off holds a
/// bounds lock is run again. At the end every account is read once, and
/// their balances sum to what they began with.
#[test]
fn transfers_go_on_while_keys_are_handed_off() {
    let (dbs, _views) = ranges(7);
    let stop = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicU64::new(0));
    let workers: Vec<_> = (0..2_i64)
        .map(|w| {
            let (db, stop, done) = (dbs[0].clone(), Arc::clone(&stop), Arc::clone(&done));
            thread::spawn(move || {
                let s = db.session("APP");
                let mut n = w;
                while !stop.load(Ordering::SeqCst) {
                    n = (n * 7 + 13) % ROWS;
                    let to = (n * 3 + 1) % ROWS;
                    let moved = exec(&s, &format!("UPDATE T SET V = V - 1 WHERE K = {n}"))
                        .and_then(|_| exec(&s, &format!("UPDATE T SET V = V + 1 WHERE K = {to}")))
                        .and_then(|_| s.commit().map_err(|e| e.code));
                    if moved.is_ok() {
                        done.fetch_add(1, Ordering::SeqCst);
                    } else {
                        drop(s.rollback());
                    }
                }
            })
        })
        .collect();
    for round in 0..3_u64 {
        let (a, b) = (round * 2 + 2, round * 2 + 3);
        for sql in [
            format!("ALTER RANGE 1 SPLIT AT APP.T (100) INTO RANGE {a}"),
            format!("ALTER RANGE {a} SPLIT AT APP.T (150) INTO RANGE {b}"),
            format!("ALTER RANGE {a} MOVE BOUNDARY TO APP.T (50)"),
            "ALTER RANGE 1 MOVE BOUNDARY TO APP.T (120)".to_owned(),
            format!("ALTER RANGE {a} MERGE INTO RANGE 1"),
            format!("ALTER RANGE {b} MERGE INTO RANGE 1"),
        ] {
            while let Err(e) = dbs[0].session("OPS").run(&sql) {
                assert_eq!(e.code, Code::Conflict, "{sql}: {e}");
            }
        }
    }
    stop.store(true, Ordering::SeqCst);
    for worker in workers {
        worker.join().unwrap();
    }
    assert!(done.load(Ordering::SeqCst) > 0, "transfers ran");
    assert_eq!(held(&dbs[0]), keys(0, ROWS), "every row is range 1's again");
    let all = rows(&dbs[0].session("APP"), "SELECT COUNT(*), COUNT(DISTINCT K), SUM(V) FROM T").unwrap();
    assert_eq!(all, [format!("{ROWS},{ROWS},{}", ROWS * 100)]);
}

/// Verifies: [EXTENSION] RULES.md D3789, D3790, D4296. A SERIALIZABLE
/// transaction on range 1's node writes a row range 2 holds, range 1 its
/// anchor, and commits; range 2 then merges into range 1, the anchor,
/// and the merge commits at once, the row written among those handed.
/// Regression test (R-TEST-7). The anchor read the row's key where it ran
/// and wrote nothing there, and its commit left that read held as if
/// still prepared, so the merge's branch writing the row was refused with
/// SQLSTATE 40001 every time it was run.
#[test]
fn rows_a_transaction_over_ranges_wrote_are_handed_to_its_anchor() {
    let (dbs, _views) = ranges(2);
    ran(&dbs[0], "ALTER RANGE 1 SPLIT AT APP.T (100) INTO RANGE 2");
    let s = dbs[0].session("APP");
    exec(&s, "SET TRANSACTION ISOLATION LEVEL SERIALIZABLE").unwrap();
    exec(&s, "UPDATE T SET V = 7 WHERE K = 150").unwrap();
    s.commit().unwrap();
    ran(&dbs[0], "ALTER RANGE 2 MERGE INTO RANGE 1");
    assert_eq!((held(&dbs[0]), held(&dbs[1])), (keys(0, ROWS), Vec::new()));
    assert_eq!(rows(&dbs[0].session("APP"), "SELECT V FROM T WHERE K = 150").unwrap(), ["7"]);
}

/// Verifies: [EXTENSION] RULES.md D3791, D4190. A database made new that
/// takes another range's catalog, and then its bounds, holds both after a
/// crash, recovery making the catalog and the bounds again from their
/// records, as before the crash. Told to take the same catalog again, it
/// takes it as done (RULES.md D4241). One that holds a table takes no
/// other catalog, SQLCODE -900.
#[test]
fn a_catalog_taken_and_bounds_given_outlast_a_crash() {
    let source = Database::new();
    source.schema(SCHEMA).unwrap();
    let scratch = crate::common::Scratch::new("handed-adopted");
    let dir = scratch.path("db");
    let (made, _) = super::super::open(&dir);
    made.adopt_catalog(&source.catalog_image().unwrap()).unwrap();
    made.set_span_bounds(turborel::span::Bounds::serving(2, turborel::span::Interval::every(), (1, 0))).unwrap();
    let expected = super::super::state(&made);
    assert!(expected.iter().any(|line| line.contains("bounds: Some")), "{expected:?}");
    let (db, opened) = super::super::open(&dir);
    assert!(matches!(opened, turborel::db::Opened::Recovered(_)), "{opened:?}");
    assert_eq!(super::super::state(&db), expected);
    assert_eq!(rows(&db.session("APP"), "SELECT COUNT(*) FROM T").unwrap(), ["0"], "the catalog's table is made again");
    db.adopt_catalog(&source.catalog_image().unwrap()).unwrap();
    source.schema("CREATE SCHEMA AUTHORIZATION ZED CREATE TABLE Z (K INTEGER NOT NULL PRIMARY KEY)").unwrap();
    assert_eq!(db.adopt_catalog(&source.catalog_image().unwrap()).map_err(|e| e.code), Err(Code::Unsupported));
    drop((db, made));
}

/// The bounds range 1 logs at the cutover of a split at key 100 into
/// range 2 of `dbs`, cut short there: its keys below 100, handing those
/// from 100 to range 2.
fn handing(dbs: &[Database]) -> turborel::span::Bounds {
    let table = turborel::catalog::QualifiedName { auth: "APP".into(), ident: "T".into() };
    let at = dbs[0].span_key(&table, &[turborel::value::Value::Exact(turborel::value::Decimal::new(100, 0))]).unwrap();
    let kept = turborel::span::Interval { low: Vec::new(), high: Some(at.clone()) };
    let handed = turborel::span::Interval { low: at, high: None };
    turborel::span::Bounds { peer: 2, handing: Some(handed), ..turborel::span::Bounds::serving(1, kept, (0, 0)) }
}

/// Range 2 of `dbs` as a split into it leaves it before the cutover:
/// holding range 1's catalog, incoming from range 1 with no keys.
fn incoming(dbs: &[Database], at: Vec<u8>) {
    dbs[1].adopt_catalog(&dbs[0].catalog_image().unwrap()).unwrap();
    let none = turborel::span::Interval { low: at.clone(), high: Some(at) };
    let bounds = turborel::span::Bounds { state: State::Incoming, peer: 1, ..turborel::span::Bounds::serving(2, none, (1, 0)) };
    dbs[1].set_span_bounds(bounds).unwrap();
}

/// Verifies: [EXTENSION] RULES.md D3789. A split cut short after its
/// cutover logged range 1's bounds handing the keys from 100 is ended by
/// the next hand-off range 1 runs. Its rows of those keys still there,
/// the transaction rolled back, so range 1 takes the keys back, and the
/// split run again moves them. Its rows gone, the transaction committed,
/// so range 2, never told, is given the keys, and the next move goes on
/// from there.
#[test]
fn a_hand_off_cut_short_is_ended_by_the_next() {
    let (dbs, _views) = ranges(2);
    let cut = handing(&dbs);
    incoming(&dbs, cut.keys.high.clone().unwrap());
    dbs[0].set_span_bounds(cut).unwrap();
    ran(&dbs[0], "ALTER RANGE 1 SPLIT AT APP.T (100) INTO RANGE 2");
    assert_eq!((held(&dbs[0]), held(&dbs[1])), (keys(0, 100), keys(100, ROWS)), "rolled back, then split again");

    let (dbs, _views) = ranges(2);
    ran(&dbs[0], "ALTER RANGE 1 SPLIT AT APP.T (100) INTO RANGE 2");
    let cut = handing(&dbs);
    let none = turborel::span::Interval { low: cut.keys.high.clone().unwrap(), high: cut.keys.high.clone() };
    dbs[1]
        .set_span_bounds(turborel::span::Bounds { state: State::Incoming, peer: 1, keys: none, ..dbs[1].span_bounds().unwrap() })
        .unwrap();
    dbs[0].set_span_bounds(cut).unwrap();
    ran(&dbs[0], "ALTER RANGE 1 MOVE BOUNDARY TO APP.T (50)");
    assert_eq!((held(&dbs[0]), held(&dbs[1])), (keys(0, 50), keys(50, ROWS)), "committed, then moved");
    assert_eq!(dbs[0].span_bounds().map(|b| (b.state, b.peer, b.above, b.handing)), Some((State::Serving, 0, 2, None)));
}
