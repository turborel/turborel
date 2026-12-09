//! A run of a graph's whole structure a crash cut (RULES.md D1584). A
//! primary logs its graph as one run when a member asks for it, or as it
//! opens recovered, after the index's definition. The run begins by
//! emptying a copy and ends with a delta of its own. A crash that synced
//! the run's first records and not the rest leaves a replay part of the
//! graph, so recovery builds the index of its rows and holds every entry.
//! A member following keeps such a run, as its stream brings the rest,
//! but builds the index of its rows once promoted, and once a log it
//! follows goes on past a gap, as no log brings the rest then.

use std::path::Path;
use std::sync::Arc;

use turborel::db::{Database, OpenOptions, Opened, Standby, cut_next_run};
use turborel::log::{Log, Lsn, MemoryLog};
use turborel::threads::JobPolicy;

use super::takeover::ready;
use super::{METHODS, answers, filled, insert, open, replayed};
use crate::common::{Scratch, after_crash};

/// The bytes of the one piece of the run the log keeps, a few records.
const KEPT_BYTES: usize = 4_096;

/// The index of the crash test. Each test cuts the runs of an index of its
/// own name, as `cut_next_run` is keyed by it, so tests running at once
/// never cut each other's runs.
const RUN_INDEX: &str = "T_CUT_RUN";
/// The index of the promotion test.
const PROMOTED_INDEX: &str = "T_CUT_PROMOTED";
/// The index of the test of a promotion's build.
const AS_BUILT_INDEX: &str = "T_CUT_AS_BUILT";
/// The index of the gap test.
const GAP_INDEX: &str = "T_CUT_GAP";

/// Verifies: [DESIGN] RULES.md D4288, D1584, D25. For each graph method,
/// built on one thread and on four, a database crashed after it logged a
/// run of its whole graph a member asked for, only the run's first records
/// logged, recovered by the replay of its log, serves at once, the index
/// not ready. Once the index rebuild job ran, the index is ready, holds
/// every entry its table's rows give and answers as the database before
/// the crash did.
#[test]
fn recovery_builds_a_graph_whose_whole_run_a_crash_cut() {
    for (method, degree) in METHODS.iter().flat_map(|m| [(*m, 1), (*m, 4)]) {
        let scratch = Scratch::new(&format!("linked-cut-{method}-{degree}"));
        let dir = scratch.path("db");
        let crashed = crashed_primary_on(&dir, (RUN_INDEX, method), degree);
        let found = answers(&crashed);
        let (db, opened) = open(&dir);
        assert!(matches!(opened, Opened::Recovered(_)), "{method} {degree}: {opened:?}");
        assert!(!ready(&db, RUN_INDEX), "{method} {degree}");
        db.run_due().unwrap();
        assert!(ready(&db, RUN_INDEX), "{method} {degree}");
        assert_eq!(db.index_entries(RUN_INDEX).unwrap(), 1_000, "{method} {degree}");
        assert_eq!(answers(&db), found, "{method} {degree}");
        drop(crashed);
    }
}

/// A database in `dir` of S.T and its graph index `index` of `method`,
/// built on one thread, that logged a run of its whole graph a member
/// asked for of which only the first records reached the log, so dropped
/// it is crashed holding the run cut.
pub(super) fn crashed_primary(dir: &Path, (index, method): (&str, &str)) -> Database {
    crashed_primary_on(dir, (index, method), 1)
}

/// `crashed_primary`, built on `degree` threads.
fn crashed_primary_on(dir: &Path, (index, method): (&str, &str), degree: i64) -> Database {
    let (crashed, _) = open(dir);
    filled(&crashed, degree);
    let s = crashed.session("S");
    s.run(&format!("CREATE INDEX {index} ON T (V) USING {method}")).unwrap();
    s.commit().unwrap();
    cut_next_run(index, KEPT_BYTES);
    assert!(crashed.whole_wanted(index, Lsn(0)).unwrap(), "{method} {degree}");
    // The rest of the run, never logged, as the crash came first.
    cut_next_run(index, 0);
    assert_eq!(crashed.index_entries(index).unwrap(), 1_000, "{method} {degree}");
    crashed
}

/// A primary of S.T of `rows` rows, a thousand or more, and its graph
/// index `index` of `method`, on `log`, that logged a run of its whole
/// graph a member asked for of which only the first records reached the
/// log, as a crash of the member following it leaves the member holding.
pub(super) fn cut_primary(index: &str, method: &str, log: &Arc<MemoryLog>, rows: u64) -> Database {
    let primary = Database::new();
    primary.set_log(Arc::clone(log) as Arc<dyn Log>).unwrap();
    filled(&primary, 1);
    if rows > 1_000 {
        insert(&primary.session("S"), (1_000, rows));
    }
    let s = primary.session("S");
    s.run(&format!("CREATE INDEX {index} ON T (V) USING {method}")).unwrap();
    s.commit().unwrap();
    cut_next_run(index, KEPT_BYTES);
    assert!(primary.whole_wanted(index, Lsn(0)).unwrap(), "{method}");
    cut_next_run(index, 0);
    primary
}

/// A database following, opened from `dir` as a crash left it, given the
/// records of `log` after those it holds. Where the log ends.
pub(super) fn crashed_follower(dir: &Path, log: &MemoryLog) -> (Database, Lsn) {
    let follower = Database::new();
    follower.set_job_policy(JobPolicy::Manual).unwrap();
    let held = follower.open_following(&after_crash(), dir, &OpenOptions::default()).unwrap();
    let end = replayed(&follower, log, Lsn(held.0.saturating_add(1)));
    (follower, end)
}

/// Verifies: [DESIGN] RULES.md D1584, D4288, D57. For each graph method, a
/// database following that crashed holding a run of the whole graph cut
/// short, recovered and given the log again, holds the run cut, as no log
/// brings its rest. Promoted, it builds the index of its rows as it
/// serves: every entry, and the answers of the primary.
#[test]
fn a_follower_promoted_with_a_whole_run_cut_builds_the_graph_of_its_rows() {
    for method in METHODS {
        let scratch = Scratch::new(&format!("linked-cut-promoted-{method}"));
        let log = Arc::new(MemoryLog::new());
        let primary = cut_primary(PROMOTED_INDEX, method, &log, 1_000);
        let (first, _) = crashed_follower(&scratch.path("follower"), &log);
        drop(first);
        let (follower, _) = crashed_follower(&scratch.path("follower"), &log);
        follower.promote(Arc::new(MemoryLog::new())).unwrap();
        follower.run_due().unwrap();
        assert_eq!(follower.index_entries(PROMOTED_INDEX).unwrap(), 1_000, "{method}");
        assert_eq!(answers(&follower), answers(&primary), "{method}");
        assert!(follower.linked_stamp(PROMOTED_INDEX).unwrap().0.is_some(), "{method}");
    }
}

/// Verifies: [DESIGN] RULES.md D4287, D1584. For each graph method, a
/// database following that holds a run of the whole graph cut short and
/// is promoted builds the index of its rows as CREATE INDEX built it on
/// its primary, by its inserts at the same degree, so its graph is the
/// primary's, its fingerprint alike. A promotion that loaded the index
/// whole ran the paper's two passes over every vector instead, a build
/// several times the primary's, which a view change waited on before the
/// new primary served, and made a graph of its own. Fails without the fix.
#[test]
fn a_follower_promoted_with_a_whole_run_cut_builds_the_graph_as_its_primary_did() {
    for method in METHODS {
        let scratch = Scratch::new(&format!("linked-cut-as-built-{method}"));
        let log = Arc::new(MemoryLog::new());
        let primary = cut_primary(AS_BUILT_INDEX, method, &log, 1_000);
        let (follower, _) = crashed_follower(&scratch.path("follower"), &log);
        follower.promote(Arc::new(MemoryLog::new())).unwrap();
        follower.run_due().unwrap();
        let (built, at_primary) = (follower.linked_stamp(AS_BUILT_INDEX).unwrap(), primary.linked_stamp(AS_BUILT_INDEX).unwrap());
        assert!(at_primary.1.is_some(), "{method}");
        assert_eq!(built.1, at_primary.1, "{method}");
    }
}

/// Verifies: [DESIGN] RULES.md D1584, D57. For each graph method, a
/// database following that crashed holding a run of the whole graph cut
/// short, recovered, then given a log that goes on past a gap, as another
/// primary's or another timeline's after a failover, holds none of the
/// run's rest. It refuses nothing: it builds the index of its rows, asks
/// for a run of the whole, and once given it holds the primary's graph
/// and follows its changes again.
#[test]
fn a_follower_past_a_gap_after_a_whole_run_cut_asks_for_the_graph() {
    for method in METHODS {
        let scratch = Scratch::new(&format!("linked-cut-gap-{method}"));
        let log = Arc::new(MemoryLog::new());
        let primary = cut_primary(GAP_INDEX, method, &log, 1_000);
        let (first, _) = crashed_follower(&scratch.path("follower"), &log);
        drop(first);
        let (follower, at) = crashed_follower(&scratch.path("follower"), &log);
        insert(&primary.session("S"), (5_000, 5_010));
        let at = replayed(&follower, &log, at);
        let (replayed_through, wanted) = follower.wanted_wholes().unwrap();
        assert_eq!(wanted, vec![GAP_INDEX.to_owned()], "{method}");
        assert!(primary.whole_wanted(GAP_INDEX, replayed_through).unwrap(), "{method}");
        let at = replayed(&follower, &log, at);
        assert_eq!(follower.linked_stamp(GAP_INDEX).unwrap(), primary.linked_stamp(GAP_INDEX).unwrap(), "{method}");
        assert_eq!(follower.index_entries(GAP_INDEX).unwrap(), 1_010, "{method}");
        // It follows the primary's changes again.
        insert(&primary.session("S"), (6_000, 6_010));
        replayed(&follower, &log, at);
        assert_eq!(follower.linked_stamp(GAP_INDEX).unwrap(), primary.linked_stamp(GAP_INDEX).unwrap(), "{method}: followed");
        assert_eq!(answers(&follower), answers(&primary), "{method}");
    }
}
