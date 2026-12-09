//! A graph index made anew as its table's storage is written again, at its
//! edges (RULES.md D4317). A primary that crashed after the ALTER's commit
//! and before the run of the index's whole, recovered, has its index
//! rebuild job build the index of its rows and log it whole, so a copy following ends with the graph it
//! serves. After a TRUNCATE TABLE a copy holds the index empty and ready,
//! searched with no fallback, and takes the rows inserted after.

use std::path::Path;
use std::sync::Arc;

use turborel::db::{Database, OpenOptions, Opened, Standby, cut_next_run, lose_next_run};
use turborel::log::{Log, Lsn, MemoryLog};
use turborel::threads::JobPolicy;
use turborel::value::{Decimal, Value};

use super::{DIMS, LINKED, METHODS, answers, filled, following_by_hand, insert, kind, vector};
use crate::common::{Scratch, after_crash, rows};
use crate::following::Given;

/// The index of the crash test, named for it alone, as `lose_next_run` is
/// keyed by its name.
const LOST: &str = "T_LOST_RUN";

/// A database kept in `dir` on `log`, as a crash left it, its checkpoints
/// only when asked, and how it opened.
fn opened(dir: &Path, log: &Arc<MemoryLog>) -> (Database, Opened) {
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    db.set_setting("CHECKPOINT.AFTER_CHANGES", &Value::Exact(Decimal::new(i128::from(i64::MAX), 0))).unwrap();
    db.set_log_storage(Box::new(Given(Arc::clone(log)))).unwrap();
    let opened = db.open_files(&after_crash(), dir, &OpenOptions::default()).unwrap();
    (db, opened)
}

/// Whether `log` holds a record of an index's structure from `from`.
fn linked_from(log: &MemoryLog, from: Lsn) -> bool {
    log.read_from(from).map(Result::unwrap).any(|(_, bytes)| kind(&bytes) == LINKED)
}

/// The nearest ten rows to one vector through `db`, approximate with no
/// fallback to the table, so a search an index declines is refused.
fn searched(db: &Database) -> Result<Vec<String>, turborel::error::Code> {
    let s = db.session("S");
    s.run("SET VECTOR.APPROX_FALLBACK = 'OFF'").unwrap();
    let sql = format!("SELECT N FROM T ORDER BY VECTOR_DISTANCE(V, {}, 'EUCLIDEAN') FETCH APPROX FIRST 10 ROWS ONLY", vector(7, DIMS));
    let found = rows(&s, &sql);
    s.run("ROLLBACK").unwrap();
    found
}

/// Verifies: [DESIGN] RULES.md D4317, D1584, D25. Regression test. For
/// each graph method, a primary that crashed after an ALTER TABLE ADD
/// COLUMN's commit and before any record of the run of its index made
/// anew reached the log, recovered, serves before the run is logged, and
/// once its index rebuild job ran holds every entry and has logged the
/// run of its whole. A database following its log through the
/// recovery holds the same entries, fingerprint and answers, and searches
/// the index with no fallback.
#[test]
fn a_primary_crashed_before_the_run_of_an_index_made_anew_logs_it_once_recovered() {
    for method in METHODS {
        let scratch = Scratch::new(&format!("linked-renewed-crash-{method}"));
        let log = Arc::new(MemoryLog::new());
        let (crashed, _) = opened(&scratch.path("db"), &log);
        filled(&crashed, 1);
        let s = crashed.session("S");
        s.run(&format!("CREATE INDEX {LOST} ON T (V) USING {method}")).unwrap();
        s.commit().unwrap();
        let from = log.end();
        lose_next_run(LOST);
        s.run("ALTER TABLE T ADD COLUMN ADDED INTEGER").unwrap();
        s.commit().unwrap();
        cut_next_run(LOST, 0);
        assert!(!linked_from(&log, from), "{method}: the run never logged");
        let (db, how) = opened(&scratch.path("db"), &log);
        assert!(matches!(how, Opened::Recovered(_)), "{method}: {how:?}");
        assert!(!linked_from(&log, from), "{method}: the run waits for the index rebuild job");
        db.run_due().unwrap();
        assert_eq!(db.index_entries(LOST).unwrap(), 1_000, "{method}");
        assert!(linked_from(&log, from), "{method}: the run logged by the job");
        let follower = following_by_hand();
        Standby::replay(&follower, &mut log.read_from(Lsn(0))).unwrap();
        assert_eq!(follower.index_entries(LOST).unwrap(), 1_000, "{method}");
        assert_eq!(follower.linked_stamp(LOST).unwrap(), db.linked_stamp(LOST).unwrap(), "{method}");
        assert_eq!(answers(&follower), answers(&db), "{method}");
        assert_eq!(searched(&follower).map(|found| found.len()), Ok(10), "{method}");
        drop((s, crashed));
    }
}

/// Verifies: [DESIGN] RULES.md D4317, D1584. Regression test. For each
/// graph method, a database following a primary that truncated its
/// table holds the index empty and its run ended: a search with no
/// fallback gives no row rather than declining, and its checkpoint is not
/// held back by a run begun. Given the rows inserted after, it holds as
/// many entries, the same fingerprint and the same answers as the primary.
#[test]
fn a_follower_holds_an_index_truncated_empty_and_ready() {
    for method in METHODS {
        let scratch = Scratch::new(&format!("linked-renewed-truncated-{method}"));
        let log = Arc::new(MemoryLog::new());
        let primary = Database::new();
        primary.set_log(Arc::clone(&log) as Arc<dyn Log>).unwrap();
        filled(&primary, 1);
        let s = primary.session("S");
        s.run(&format!("CREATE INDEX T_V ON T (V) USING {method}")).unwrap();
        s.commit().unwrap();
        s.run("TRUNCATE TABLE T").unwrap();
        s.commit().unwrap();
        let follower = Database::new();
        follower.set_job_policy(JobPolicy::Manual).unwrap();
        follower.open_following(&after_crash(), &scratch.path("follower"), &OpenOptions::default()).unwrap();
        Standby::replay(&follower, &mut log.read_from(Lsn(0))).unwrap();
        assert_eq!(follower.index_entries("T_V").unwrap(), 0, "{method}");
        assert_eq!(searched(&follower), Ok(Vec::new()), "{method}: searched, not declined");
        if let Err(e) = follower.checkpoint() {
            assert!(!e.msg.contains("run of its whole begun"), "{method}: {e:?}");
        }
        let at = log.end();
        insert(&s, (5_000, 5_100));
        Standby::replay(&follower, &mut log.read_from(at)).unwrap();
        assert_eq!(follower.index_entries("T_V").unwrap(), 100, "{method}");
        assert_eq!(follower.linked_stamp("T_V").unwrap(), primary.linked_stamp("T_V").unwrap(), "{method}");
        assert_eq!(answers(&follower), answers(&primary), "{method}");
    }
}
