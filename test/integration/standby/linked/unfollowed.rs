//! A graph index that lost its primary's stream (RULES.md D1584). A copy
//! whose lists are not its primary's, as damaged pages would leave them,
//! meets a list pruned it never held. Recovery and a database following
//! then tell it as a warning, build the index again of its rows and go on.
//! The index's fingerprint differs from its primary's, so members decline
//! its parts, until a run of its whole graph comes. A follower asks its
//! primary for one, which logs one for every ask made before it.

use std::sync::Arc;

use turborel::db::{Database, OpenOptions, Opened, scramble_before_replay};
use turborel::diagnostics::{Event, Level};
use turborel::log::{Log, Lsn, MemoryLog};
use turborel::threads::JobPolicy;
use turborel::value::{Decimal, Value};

use super::{answers, built_beside, filled, following_by_hand, insert, replayed};
use crate::common::{Kept, Scratch, after_crash, rows};

/// The positions `kept` told a warning that index T_V lost the stream at.
fn unfollowed(kept: &Kept) -> Vec<u64> {
    let mut at = Vec::new();
    for e in kept.events() {
        if let Event::IndexUnfollowed { index, at: told } = &e
            && index == "T_V"
            && e.level() == Level::Warning
        {
            at.push(*told);
        }
    }
    at
}

/// The count of S.T's rows in `db`.
fn count(db: &Database) -> Vec<String> {
    let s = db.session("S");
    let n = rows(&s, "SELECT COUNT(*) FROM T").unwrap();
    s.commit().unwrap();
    n
}

/// Verifies: [DESIGN] RULES.md D1584, D57. A follower whose lists are
/// damaged meets a pruned list it never held. It tells a warning naming
/// the index and the position, goes on following, and builds the index
/// again, whose fingerprint is then not the primary's. It asks for a run
/// of the whole graph; the primary logs one for its ask and none for an
/// ask made again before the run, and once the follower replays it, it
/// holds the primary's graph and asks no more.
#[test]
fn a_follower_that_lost_the_stream_asks_and_holds_the_graph_again() {
    let log = Arc::new(MemoryLog::new());
    let primary = Database::new();
    primary.set_log(Arc::clone(&log) as Arc<dyn Log>).unwrap();
    filled(&primary, 1);
    built_beside(&primary, "hnsw");
    let follower = following_by_hand();
    let kept = Kept::default();
    follower.set_diagnostics(Box::new(kept.clone())).unwrap();
    let at = replayed(&follower, &log, Lsn(0));
    let seq = primary.linked_stamp("T_V").unwrap().0.unwrap();
    scramble_before_replay("T_V", seq);
    insert(&primary.session("S"), (5_000, 6_000));
    let lost_at = replayed(&follower, &log, at);
    let told = unfollowed(&kept);
    assert!(told.len() == 1 && told.iter().all(|p| *p >= at.0 && *p < lost_at.0), "{told:?}");
    assert_eq!(count(&follower), count(&primary), "following goes on");
    assert_ne!(follower.linked_stamp("T_V").unwrap().1, primary.linked_stamp("T_V").unwrap().1, "its parts declined");
    let (replayed_at, wanted) = follower.wanted_wholes().unwrap();
    assert_eq!(wanted, ["T_V"]);
    assert!(primary.whole_wanted("T_V", replayed_at).unwrap(), "a run for the ask");
    assert!(!primary.whole_wanted("T_V", replayed_at).unwrap(), "none for the ask again");
    replayed(&follower, &log, lost_at);
    assert_eq!(follower.linked_stamp("T_V").unwrap(), primary.linked_stamp("T_V").unwrap());
    assert_eq!(follower.wanted_wholes().unwrap().1, Vec::<String>::new());
    assert_eq!(answers(&follower), answers(&primary));
    let (after, _) = follower.wanted_wholes().unwrap();
    assert!(primary.whole_wanted("T_V", after).unwrap(), "an ask after the run is answered again");
}

/// Verifies: [DESIGN] RULES.md D1584. A primary logs a run of an index's
/// whole structure for an ask unless it follows another's log, holds no
/// such index, holds one whose structure the log does not hold, or logged
/// a run after the ask's position, each alone.
#[test]
fn a_whole_run_is_logged_unless_an_ask_is_answered_or_wrong() {
    let log = Arc::new(MemoryLog::new());
    let primary = Database::new();
    primary.set_log(Arc::clone(&log) as Arc<dyn Log>).unwrap();
    filled(&primary, 1);
    built_beside(&primary, "hnsw");
    let s = primary.session("S");
    s.run("CREATE INDEX T_N ON T (N)").unwrap();
    s.commit().unwrap();
    let follower = following_by_hand();
    replayed(&follower, &log, Lsn(0));
    assert!(!follower.whole_wanted("T_V", Lsn(u64::MAX)).unwrap(), "it follows");
    assert!(!primary.whole_wanted("T_NONE", Lsn(u64::MAX)).unwrap(), "no such index");
    assert!(!primary.whole_wanted("T_N", Lsn(u64::MAX)).unwrap(), "its structure not logged");
    assert!(primary.whole_wanted("T_V", log.end()).unwrap(), "each condition false");
    assert!(!primary.whole_wanted("T_V", Lsn(0)).unwrap(), "a run logged after the ask");
}

/// Verifies: [DESIGN] RULES.md D1584, D25. Recovery whose replay meets a
/// pruned list the index's damaged lists never held tells a warning,
/// builds the index again of its rows and opens. The index then waits for
/// nothing, its whole graph logged once the log is set, and answers.
#[test]
fn recovery_that_lost_the_stream_builds_the_index_again() {
    let scratch = Scratch::new("linked-unfollowed-recovered");
    let dir = scratch.path("db");
    let (crashed, _) = opened(&dir, None);
    filled(&crashed, 1);
    built_beside(&crashed, "hnsw");
    let seq = crashed.linked_stamp("T_V").unwrap().0.unwrap();
    insert(&crashed.session("S"), (5_000, 5_500));
    let kept = Kept::default();
    scramble_before_replay("T_V", seq);
    let (db, how) = opened(&dir, Some(&kept));
    assert!(matches!(how, Opened::Recovered(_)), "{how:?}");
    assert_eq!(unfollowed(&kept).len(), 1);
    assert_eq!(db.wanted_wholes().unwrap().1, Vec::<String>::new());
    assert_eq!(count(&db), count(&crashed));
    assert!(answers(&db).iter().all(|found| found.len() == 10));
    drop(crashed);
}

/// A database kept in `dir`, as a crash left it, telling `kept` its
/// events, and how it opened.
fn opened(dir: &std::path::Path, kept: Option<&Kept>) -> (Database, Opened) {
    let db = Database::new();
    db.set_job_policy(JobPolicy::Manual).unwrap();
    if let Some(kept) = kept {
        db.set_diagnostics(Box::new(kept.clone())).unwrap();
    }
    db.set_setting("CHECKPOINT.AFTER_CHANGES", &Value::Exact(Decimal::new(i128::from(i64::MAX), 0))).unwrap();
    let how = db.open_files(&after_crash(), dir, &OpenOptions::default()).unwrap();
    (db, how)
}
