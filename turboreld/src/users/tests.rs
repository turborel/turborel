//! Unit tests of the work a node does once it writes its log (RULES.md
//! D4281, R-TEST-1).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use turborel::db::Database;

use super::{Writing, once_serving};

/// The longest a test waits for the work's task to end. It only turns a
/// hang into a failure.
const BOUND: Duration = Duration::from_secs(30);

/// Runs `once_serving` with work that fails its first try, and gives the
/// tries made once its task ended. The node writes, and the first try
/// fails. If `ends_service`, that try's failure came as the node stopped
/// writing, a view change ending its service, and the node writes again
/// two looks later. Else the node writes on, the failure the work's own.
fn tries_until_ended(ends_service: bool) -> usize {
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    let (looks_left, tries) = (Arc::new(Mutex::new(None::<u32>)), Arc::new(AtomicUsize::new(0)));
    let (ended, gone) = mpsc::channel::<()>();
    let seen = Arc::clone(&looks_left);
    let writes = move || {
        let _held_until_the_task_ends = &ended;
        let mut left = seen.lock().unwrap();
        match *left {
            Some(0) | None => Some(true),
            Some(n) => {
                *left = Some(n.saturating_sub(1));
                None
            }
        }
    };
    let writing = Writing { writes: Box::new(writes), tick: Duration::from_millis(1) };
    let counted = Arc::clone(&tries);
    let work = move |_db: &Database| {
        if counted.fetch_add(1, Ordering::SeqCst) > 0 {
            return Ok(());
        }
        if ends_service {
            *looks_left.lock().unwrap() = Some(2);
        }
        Err("the replica stopped serving before its position was committed".to_owned())
    };
    once_serving(&Database::new(), writing, runtime.handle(), ("the settings given at start", work));
    assert_eq!(gone.recv_timeout(BOUND), Err(RecvTimeoutError::Disconnected), "the task ends");
    tries.load(Ordering::SeqCst)
}

/// Verifies: [DESIGN] RULES.md D4281. Start work that failed as the node's
/// service ended is done again once the node writes again, and so done.
/// Work that failed while the node still writes is not tried again. MC/DC
/// of trying again, the work failed and the node not writing after: each
/// as it was alone ends the task after one try.
#[test]
fn start_work_failed_as_the_service_ended_is_done_once_it_serves_again() {
    assert_eq!(tries_until_ended(true), 2, "tried again once it serves again");
    assert_eq!(tries_until_ended(false), 1, "its own failure is told, not tried again");
}
