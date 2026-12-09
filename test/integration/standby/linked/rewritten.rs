//! Every index of a table whose storage is written again on every copy
//! (RULES.md D1584, D4317). An ALTER TABLE that gives a table a new
//! generation of its storage makes each of its indexes new. A database
//! following the primary's log holds each as the primary does, of every
//! method, after every such ALTER and the rows inserted after it, and
//! answers alike, before and after it is promoted.

use std::ops::Range;
use std::sync::Arc;

use turborel::db::{Database, Session, Standby};
use turborel::log::{Log, Lsn, MemoryLog};
use turborel::threads::JobPolicy;

use super::{LINKED, following_by_hand, kind};
use crate::common::rows;
use crate::parallel::builds::cases::{Case, cases};

/// The rows each table is filled with before its ALTER.
const FILLED: u64 = 600;

/// The rows inserted after it.
const AFTER: u64 = 100;

/// An ALTER, by name, the statements made before the indexes and those
/// after, `{T}` the table, and whether the table has a column ADDED more than
/// its case's rows before it and after it.
type Alter = (&'static str, &'static [&'static str], &'static [&'static str], (bool, bool));

/// What a database holds of a case.
type Held = (Vec<usize>, Vec<Vec<String>>, Vec<Option<u64>>);

/// Each ALTER.
const ALTERS: [Alter; 7] = [
    ("none", &[], &[], (false, false)),
    ("add", &[], &["ALTER TABLE {T} ADD COLUMN ADDED INTEGER"], (false, true)),
    ("add default", &[], &["ALTER TABLE {T} ADD COLUMN ADDED INTEGER DEFAULT 7"], (false, true)),
    ("drop", &["ALTER TABLE {T} ADD COLUMN ADDED INTEGER"], &["ALTER TABLE {T} DROP COLUMN ADDED RESTRICT"], (true, false)),
    ("retype", &["ALTER TABLE {T} ADD COLUMN ADDED INTEGER"], &["ALTER TABLE {T} ALTER COLUMN ADDED SET DATA TYPE BIGINT"], (true, true)),
    ("reseal", &[], &["ALTER TABLE {T} RESEAL"], (false, false)),
    ("truncate", &[], &["TRUNCATE TABLE {T}"], (false, false)),
];

/// Inserts the rows of `case` numbered by `rows` through `s`, each with a
/// value of X if `wider`, not committed.
fn insert(case: &Case, s: &Session, rows: Range<u64>, wider: bool) {
    let row = |n: u64| {
        let row = (case.row)(n);
        if wider { format!("{}, 7)", row.strip_suffix(')').unwrap()) } else { row }
    };
    for start in rows.clone().step_by(250) {
        let values: Vec<String> = (start..rows.end.min(start + 250)).map(row).collect();
        s.run(&format!("INSERT INTO {} VALUES {}", case.table, values.join(", "))).unwrap();
    }
}

/// Runs each of `statements` on `table` through `db`, each committed. Whether
/// each ran.
fn ran(db: &Database, table: &str, statements: &[&str]) -> Result<(), String> {
    let s = db.session("S");
    for sql in statements {
        let sql = sql.replace("{T}", table);
        if let Err(e) = s.run(&sql).and_then(|_| s.commit()) {
            s.run("ROLLBACK").unwrap();
            return Err(format!("{sql}: {e:?}"));
        }
    }
    Ok(())
}

/// What `db` holds of `case`: each index's entries and each query's rows,
/// and each index's fingerprint.
/// Its maintenance is done first if it takes changes, as `takes` says.
fn held(db: &Database, case: &Case, takes: bool) -> Held {
    if takes {
        db.maintain().unwrap();
    }
    let entries = case.indexes.iter().map(|ix| db.index_entries(ix).unwrap()).collect();
    let s = db.session("S");
    let found = case.queries.iter().map(|(sql, _)| rows(&s, sql).unwrap()).collect();
    s.commit().unwrap();
    let prints = case.indexes.iter().map(|ix| db.linked_stamp(ix).unwrap().1).collect();
    (entries, found, prints)
}

/// The primary of `case` after the statements `before` and `after`, its
/// rows as wide as `widths` says, and its log, or the statement refused.
fn altered(case: &Case, (before, after): (&[&str], &[&str]), (wide, wider): (bool, bool)) -> Result<(Database, Arc<MemoryLog>), String> {
    let log = Arc::new(MemoryLog::new());
    let primary = Database::new();
    primary.set_job_policy(JobPolicy::Manual).unwrap();
    primary.set_log(Arc::clone(&log) as Arc<dyn Log>).unwrap();
    (case.define)(&primary);
    ran(&primary, case.table, before)?;
    let s = primary.session("S");
    insert(case, &s, 0..FILLED, wide);
    s.commit().unwrap();
    for sql in &case.create {
        s.run(sql).unwrap();
        s.commit().unwrap();
    }
    ran(&primary, case.table, after)?;
    insert(case, &s, FILLED..FILLED + AFTER, wider);
    s.commit().unwrap();
    Ok((primary, log))
}

/// Verifies: [DESIGN] RULES.md D4317, D1584. Regression test. For the
/// index of every method, after each ALTER TABLE that writes the table's
/// storage again and rows inserted after it, a database following the
/// primary's log holds as many entries in each index, the same
/// fingerprint, and answers each query as the primary does. Once promoted
/// it holds as many entries, and of an exact index answers alike.
#[test]
fn a_follower_holds_every_index_after_its_table_is_written_again() {
    let mut wrong = Vec::new();
    for case in cases() {
        for (name, before, after, widths) in ALTERS {
            let (primary, log) = match altered(&case, (before, after), widths) {
                Ok(altered) => altered,
                Err(refused) => {
                    wrong.push(format!("{} {name}: {refused}", case.method));
                    continue;
                }
            };
            let want = held(&primary, &case, true);
            let follower = following_by_hand();
            Standby::replay(&follower, &mut log.read_from(Lsn(0))).unwrap();
            let got = held(&follower, &case, false);
            if got != want {
                let same = (got.0 == want.0, got.1 == want.1, got.2 == want.2);
                wrong.push(format!("{} {name}: follower {:?} primary {:?}, alike {same:?}", case.method, got.0, want.0));
            }
            follower.promote(Arc::new(MemoryLog::new())).unwrap();
            let promoted = held(&follower, &case, true);
            // An approximate index trains again once promoted (D1580), so
            // only an exact one's answers are its primary's.
            if promoted.0 != want.0 || (case.exact && promoted.1 != want.1) {
                let same = (promoted.0 == want.0, promoted.1 == want.1);
                wrong.push(format!("{} {name}: promoted {:?} primary {:?}, alike {same:?}", case.method, promoted.0, want.0));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The methods whose structure the log holds, among the cases.
const LOGGED: [&str; 3] = ["hnsw", "diskann", "hybrid"];

/// Verifies: [DESIGN] RULES.md D4317, D1584, D57. Regression test. For
/// each method whose structure the log holds, a database following given
/// the primary's records through an ALTER TABLE ADD COLUMN's commit, and
/// not the run of the index made anew that follows it, holds a run begun.
/// Promoted then, its index rebuild job builds the index of its rows, and
/// it holds as many entries and answers each query as the primary does.
#[test]
fn a_follower_promoted_before_the_run_of_an_index_made_anew_builds_it() {
    for case in cases().into_iter().filter(|c| LOGGED.contains(&c.method)) {
        let log = Arc::new(MemoryLog::new());
        let primary = Database::new();
        primary.set_job_policy(JobPolicy::Manual).unwrap();
        primary.set_log(Arc::clone(&log) as Arc<dyn Log>).unwrap();
        (case.define)(&primary);
        let s = primary.session("S");
        insert(&case, &s, 0..FILLED, false);
        s.commit().unwrap();
        for sql in &case.create {
            s.run(sql).unwrap();
            s.commit().unwrap();
        }
        let from = log.end();
        ran(&primary, case.table, &["ALTER TABLE {T} ADD COLUMN ADDED INTEGER"]).unwrap();
        let want = held(&primary, &case, true);
        let run = log.read_from(from).map(Result::unwrap).find(|(_, bytes)| kind(bytes) == LINKED).map(|(at, _)| at).unwrap();
        let follower = following_by_hand();
        let before = log.read_from(Lsn(0)).take_while(|read| read.as_ref().is_ok_and(|(at, _)| *at < run));
        Standby::replay(&follower, &mut before.collect::<Vec<_>>().into_iter()).unwrap();
        follower.promote(Arc::new(MemoryLog::new())).unwrap();
        follower.run_due().unwrap();
        assert_eq!(held(&follower, &case, true).0, want.0, "{}", case.method);
        assert_eq!(held(&follower, &case, true).1.len(), want.1.len(), "{}", case.method);
    }
}
