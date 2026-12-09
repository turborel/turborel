//! Every index of a table whose storage is written again on every copy
//! (RULES.md D1584, D4317). An ALTER TABLE that gives a table a new
//! generation of its storage makes each of its indexes new. A database
//! following the primary's log holds each as the primary does, of every
//! method, after every such ALTER and the rows inserted after it, and
//! answers alike, before and after it is promoted.

use std::sync::Arc;

use turborel::db::{Database, Standby};
use turborel::log::{Log, Lsn, MemoryLog};
use turborel::threads::JobPolicy;

use super::following_by_hand;
use crate::common::rows;
use crate::parallel::builds::cases::{Case, cases};

/// The rows each table is filled with before its ALTER.
const FILLED: u64 = 600;

/// The rows inserted after it.
const AFTER: u64 = 100;

/// Each ALTER, by name, the statements made before the indexes and those
/// after, `{T}` the table.
const ALTERS: [(&str, &[&str], &[&str]); 6] = [
    ("add", &[], &["ALTER TABLE {T} ADD COLUMN X INTEGER"]),
    ("add default", &[], &["ALTER TABLE {T} ADD COLUMN X INTEGER DEFAULT 7"]),
    ("drop", &["ALTER TABLE {T} ADD COLUMN X INTEGER"], &["ALTER TABLE {T} DROP COLUMN X"]),
    ("retype", &["ALTER TABLE {T} ADD COLUMN X INTEGER"], &["ALTER TABLE {T} ALTER COLUMN X SET DATA TYPE BIGINT"]),
    ("reseal", &[], &["ALTER TABLE {T} RESEAL"]),
    ("truncate", &[], &["TRUNCATE TABLE {T}"]),
];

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

/// What `db` holds of `case`: each index's entries and each query's rows.
fn held(db: &Database, case: &Case) -> (Vec<usize>, Vec<Vec<String>>) {
    db.maintain().unwrap();
    let entries = case.indexes.iter().map(|ix| db.index_entries(ix).unwrap()).collect();
    let s = db.session("S");
    let found = case.queries.iter().map(|(sql, _)| rows(&s, sql).unwrap()).collect();
    s.commit().unwrap();
    (entries, found)
}

/// The primary of `case` after `alter`, and its log. None if the ALTER is
/// refused of the case's table.
fn altered(case: &Case, (before, after): (&[&str], &[&str])) -> Option<(Database, Arc<MemoryLog>)> {
    let log = Arc::new(MemoryLog::new());
    let primary = Database::new();
    primary.set_job_policy(JobPolicy::Manual).unwrap();
    primary.set_log(Arc::clone(&log) as Arc<dyn Log>).unwrap();
    (case.define)(&primary);
    ran(&primary, case.table, before).ok()?;
    let s = primary.session("S");
    case.insert(&s, 0..FILLED);
    s.commit().unwrap();
    for sql in &case.create {
        s.run(sql).unwrap();
        s.commit().unwrap();
    }
    ran(&primary, case.table, after).ok()?;
    case.insert(&s, FILLED..FILLED + AFTER);
    s.commit().unwrap();
    Some((primary, log))
}

/// Verifies: [DESIGN] RULES.md D4317, D1584. Regression test. For the
/// index of every method, after each ALTER TABLE that writes the table's
/// storage again and rows inserted after it, a database following the
/// primary's log holds as many entries in each index and answers each
/// query as the primary does, and so does it once promoted.
#[test]
fn a_follower_holds_every_index_after_its_table_is_written_again() {
    let mut wrong = Vec::new();
    for case in cases() {
        for (name, before, after) in ALTERS {
            let Some((primary, log)) = altered(&case, (before, after)) else { continue };
            let want = held(&primary, &case);
            let follower = following_by_hand();
            Standby::replay(&follower, &mut log.read_from(Lsn(0))).unwrap();
            let got = held(&follower, &case);
            if got != want {
                wrong.push(format!("{} {name}: follower {:?} primary {:?}", case.method, got.0, want.0));
            }
            follower.promote(Arc::new(MemoryLog::new())).unwrap();
            let promoted = held(&follower, &case);
            if promoted != want {
                wrong.push(format!("{} {name}: promoted {:?} primary {:?}", case.method, promoted.0, want.0));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
