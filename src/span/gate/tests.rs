//! Unit tests of a range's bounds lock (RULES.md D3789): a close waits for
//! its holders, refuses a branch and holds back a begin while closed, and
//! opens again as it is dropped or runs out of time.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use super::Gate;
use crate::error::Code;

/// Long enough for a thread to reach its wait.
const SETTLE: Duration = Duration::from_millis(50);

/// Verifies: [EXTENSION] RULES.md D3789. A gate open is entered at once,
/// by a branch and a session alike; closing it waits for every holder to
/// leave, then refuses a branch and holds back a session's begin until it
/// opens again.
#[test]
fn a_close_waits_for_holders_and_holds_back_begins() {
    let gate = Arc::new(Gate::default());
    let held = gate.try_enter().expect("an open gate is entered");
    let began = AtomicBool::new(false);
    thread::scope(|s| {
        let closing = s.spawn(|| gate.close(Duration::from_secs(10), &|| true));
        thread::sleep(SETTLE);
        assert!(!closing.is_finished(), "a close waits for its holder");
        assert!(gate.try_enter().is_none(), "a branch is refused while it closes");
        drop(held);
        let closed = closing.join().unwrap().expect("closed once its holder left");
        let session = s.spawn(|| {
            let entered = gate.enter();
            began.store(true, Ordering::Release);
            entered
        });
        thread::sleep(SETTLE);
        assert!(!began.load(Ordering::Acquire), "a begin waits while it is closed");
        drop(closed);
        drop(session.join().unwrap());
        assert!(began.load(Ordering::Acquire));
    });
    assert!(!gate.is_closed());
}

/// Verifies: [EXTENSION] RULES.md D3789. A close whose holders stay past
/// its wait, or whose other condition never holds, is refused with SQLCODE
/// -911 and leaves the gate open; a second close while one holds it is
/// refused at once.
#[test]
fn a_close_that_runs_out_leaves_it_open() {
    let gate = Arc::new(Gate::default());
    let held = gate.enter();
    let refused = gate.close(SETTLE, &|| true).err().expect("its holder stayed");
    assert_eq!(refused.code, Code::Conflict);
    assert!(!gate.is_closed(), "open again");
    drop(held);
    assert!(gate.close(SETTLE, &|| false).is_err(), "a prepared branch stayed");
    let closed = gate.close(SETTLE, &|| true).unwrap();
    assert!(gate.close(SETTLE, &|| true).is_err(), "closed already");
    drop(closed);
    drop(gate.try_enter().expect("open again"));
}
