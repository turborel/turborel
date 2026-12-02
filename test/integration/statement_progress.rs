//! A running statement's progress, as its session's activity lists it
//! (RULES.md D2641 to D2645). A scan, a sort, an index's build of each
//! method on one thread and on several, and a load each count their rows
//! done as they go, read between two of their batches through the test
//! hook `Database::pace_progress`, and a statement ended leaves none. What
//! a server shows of them, and who sees it, is in the server's tests.

mod builds;
mod scans;

use std::sync::{Arc, Mutex};

use turborel::db::{Database, Session};
use turborel::exec::progress::Progress;

/// What `s`'s session listed of its statement's progress at the end of
/// each batch a node counted as `s` ran `sql`, its rows fetched if it is a
/// query, then committed. Its
/// statement ended, the session lists nothing.
pub(crate) fn recorded(db: &Database, s: &Session, sql: &str) -> Vec<Vec<Progress>> {
    let stop = s.canceller();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let kept = Arc::clone(&seen);
    db.pace_progress(Some(Arc::new(move || kept.lock().unwrap().push(stop.activity().progress())))).unwrap();
    let ran = if sql.starts_with("SELECT") { crate::common::rows(s, sql).map(drop) } else { s.run(sql).map(drop).map_err(|e| e.code) };
    db.pace_progress(None).unwrap();
    ran.unwrap_or_else(|e| panic!("{sql}: {e:?}"));
    s.commit().unwrap();
    assert_eq!(s.canceller().activity().progress(), [], "{sql} ended leaves no progress");
    let seen = seen.lock().unwrap().clone();
    seen
}

/// The rows done each time in `seen` of the nodes of kind `kind`, each
/// node's own, with the rows estimated.
pub(crate) fn done(seen: &[Vec<Progress>], kind: &str) -> Vec<(u64, Option<u64>)> {
    seen.iter().flatten().filter(|p| p.kind == kind && p.member.is_none()).map(|p| (p.rows.unwrap(), p.estimated)).collect()
}

/// Whether `rows` never fall.
pub(crate) fn rising(rows: &[(u64, Option<u64>)]) -> bool {
    rows.windows(2).all(|w| w[0].0 <= w[1].0)
}
