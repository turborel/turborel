//! A range's claims met between their append and their sync, as a test of
//! a view change there meets them (RULES.md D4311). A claim held waits
//! there until the test lets it go on, so the test can end the view that
//! took it. A claim failing is refused there as in doubt, as by a view
//! that ended, each time until the test clears it.

use std::collections::BTreeMap;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Mutex, PoisonError};

use turborel::error::{Code, Result, SqlError};
use turborel_replication::service::VIEW_ENDED;

/// Which claims of a range are met.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Kind {
    /// A claim with no address, as a compute node fences itself by.
    Fence,
    /// A claim by an order, as a page node restoring the range makes.
    Ordered,
}

/// How the claims of a kind are met.
enum Met {
    /// The next is held once, its ends the one told once it is held and
    /// the one that lets it go on.
    Held(Sender<()>, Receiver<()>),
    /// Each is refused as in doubt.
    Failing,
}

/// The claims met, by their range and kind.
static MET: Mutex<BTreeMap<(u64, Kind), Met>> = Mutex::new(BTreeMap::new());

/// Holds the next claim of kind `kind` of range `range` between its append
/// and its sync. Gives the end told once it is held, and the end that lets
/// it go on, as by a send or a drop.
pub(crate) fn hold(range: u64, kind: Kind) -> (Receiver<()>, Sender<()>) {
    let (reached, at) = channel();
    let (go, gone) = channel();
    MET.lock().unwrap_or_else(PoisonError::into_inner).insert((range, kind), Met::Held(reached, gone));
    (at, go)
}

/// Refuses each claim of kind `kind` of range `range` as in doubt once it
/// is appended, until `clear`.
pub(crate) fn fail(range: u64, kind: Kind) {
    MET.lock().unwrap_or_else(PoisonError::into_inner).insert((range, kind), Met::Failing);
}

/// Meets no more claims of kind `kind` of range `range`.
pub(crate) fn clear(range: u64, kind: Kind) {
    MET.lock().unwrap_or_else(PoisonError::into_inner).remove(&(range, kind));
}

/// Meets a claim of kind `kind` of range `range`, appended at `at`, before
/// its sync, as the test asked.
///
/// # Errors
///
/// SQLCODE -919 as in doubt, of a claim failing.
pub(super) fn point(range: u64, kind: Kind, at: u64) -> Result<()> {
    let mut met = MET.lock().unwrap_or_else(PoisonError::into_inner);
    match met.remove(&(range, kind)) {
        Some(Met::Held(reached, gone)) => {
            drop(met);
            // A test that stopped waiting dropped its ends, so the claim
            // goes on.
            let _ = reached.send(());
            let _ = gone.recv();
            Ok(())
        }
        Some(Met::Failing) => {
            met.insert((range, kind), Met::Failing);
            Err(SqlError::new(Code::Connection, format!("[EXTENSION] RULES.md D4311: the claim at {at} was held by a test, {VIEW_ENDED}")))
        }
        None => Ok(()),
    }
}
