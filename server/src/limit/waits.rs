//! \[EXTENSION\] A worker's permit given up while the request it runs waits
//! long in the engine, and taken again after (RULES.md D3830, D3832).
//! SERVER.WORKERS bounds the statements that run at once so that the
//! processors are kept busy and no more. A thread that waits runs nothing.
//!
//! A commit waiting for its group's sync holds no lock (D441). Were it to
//! keep its permit, the commits waiting at once could never be more than
//! the workers, and every group the log syncs would be as narrow, however
//! many clients commit. Given up, another connection's statement runs in
//! its place and its commit may join the group the next sync makes
//! durable. That is the log flush pipelining of Johnson et al., "Aether: A
//! Scalable Approach to Logging", VLDB 2010, where a thread waiting for its
//! commit's flush leaves its processor to other work (D3830).
//!
//! A statement waiting for a lock, a table's or a row's, waits for the
//! transaction holding it to end, and that transaction ends only by a
//! request of its own, which needs a permit. Were the waiters to keep
//! theirs, as many waiters as workers would leave the holder none, and
//! every connection would stand until the waits timed out (D3832). Given
//! up, no permit is ever held by a thread that waits on another
//! transaction, so the holder always gets one in turn.
//!
//! The engine tells the thread as a wait begins and ends
//! (`turborel::threads::LongWait`), with no way to reach the request's
//! permit. So while a worker runs a connection's requests (`Loan::run`),
//! the thread keeps a permit of its own in a thread-local (`Waits`), and
//! each request's hold is moved into it as the request runs and back as it
//! ends. The thread's permit is made once for all the requests of the
//! loan, as the loan's own permit is, and let go as the loan ends, so a
//! request clones nothing every worker shares and no thread keeps the
//! database once its loan is done. While the wait's end takes a permit
//! again, the connection is shown waiting for a worker, as a request that
//! came is.

use std::cell::{Cell, RefCell};
use std::mem;
use std::sync::Arc;
use std::time::Duration;

use tokio::runtime::Handle;
use turborel::threads::{LongWait, WaitKind, set_long_wait};

use super::Permit;
use crate::shown::Present;

/// The thread's permit while a worker runs a connection's requests on it,
/// and the connection, shown waiting for a worker while the permit is
/// taken again.
struct Kept {
    permit: Permit,
    present: Present,
}

std::thread_local! {
    /// The thread's permit while a worker runs a connection's requests on
    /// it, holding the hold of the request it runs (`Waits::lent`).
    static THREADS: RefCell<Option<Kept>> = const { RefCell::new(None) };
    /// Whether the wait now under way gave the thread's permit up, so its
    /// end takes one again. A wait that gave none up takes none.
    static GAVE_UP: Cell<bool> = const { Cell::new(false) };
}

/// What the engine tells a worker's thread of its long waits.
const TOLD: LongWait = LongWait { begins: wait_begins, ends: wait_ends };

/// A wait begins, of either kind. The thread's permit is given up, if it
/// holds one and can take it again through the runtime, as a worker's
/// thread always can. Giving it up never blocks, as the engine asks.
fn wait_begins(_: WaitKind) {
    with_threads(|kept| {
        let gives = kept.permit.held.is_some() && Handle::try_current().is_ok();
        if gives {
            kept.permit.release();
        }
        // A thread past its end waits for nothing.
        let _ = GAVE_UP.try_with(|g| g.set(gives));
    });
}

/// A wait ends, of either kind. The permit it gave up is taken again, once
/// fewer statements run than SERVER.WORKERS says, ahead of every fresh
/// request (`Permit::resume`, RULES.md D4001), before the request goes
/// on, the connection shown waiting for a worker meanwhile. The engine has
/// shown the wait itself ended, so WAITING_ON tells LOCK or IO while the
/// thread waits in the engine, and WORKER after.
fn wait_ends(_: WaitKind) {
    let gave_up = GAVE_UP.try_with(|g| g.replace(false)).unwrap_or(false);
    let Some(handle) = gave_up.then(Handle::try_current).and_then(Result::ok) else { return };
    with_threads(|kept| {
        kept.present.queued();
        kept.permit.resume(&handle);
        kept.present.running(true);
    });
}

/// Runs `with` on the thread's permit, if it has one and none borrows it.
/// The engine tells the thread only while `Waits::lent` runs, so it has
/// one then.
fn with_threads(with: impl FnOnce(&mut Kept)) {
    // A thread past its end runs no request, and has no permit.
    let _ = THREADS.try_with(|t| {
        if let Ok(mut t) = t.try_borrow_mut()
            && let Some(kept) = t.as_mut()
        {
            with(kept);
        }
    });
}

/// The thread's permit while a worker runs a connection's requests, and
/// what the engine tells the thread then. Dropped, the thread has no
/// permit, and the engine tells it what it told before. So a request that
/// panics leaves no hold on the thread.
pub(crate) struct Waits {
    /// Whether the thread's permit was made, so requests are lent to it.
    kept: bool,
    /// What the engine told the thread before.
    before: Option<LongWait>,
}

impl Waits {
    /// The thread's permit, of the limit of `permit`, for the requests of
    /// the connection `present` shows.
    pub(crate) fn of(permit: &Permit, present: &Present) -> Waits {
        let made = Kept {
            permit: Permit {
                workers: Arc::clone(&permit.workers),
                shown: Arc::clone(&permit.shown),
                db: permit.db.clone(),
                held: None,
                waited: Duration::ZERO,
            },
            present: present.clone(),
        };
        let kept = THREADS.try_with(|t| t.try_borrow_mut().map(|mut t| *t = Some(made)).is_ok()).unwrap_or(false);
        // Between its requests the engine tells the thread nothing.
        Waits { kept, before: set_long_wait(None) }
    }

    /// Runs `work`, a request of `permit`'s, with the permit given up while
    /// it waits long in the engine and taken again once the wait ends, as
    /// the module's documentation says. Its wait for a worker then is the
    /// request's. The engine tells the thread only meanwhile.
    pub(crate) fn lent<T>(&self, permit: &mut Permit, work: impl FnOnce() -> T) -> T {
        if !self.kept {
            return work();
        }
        with_threads(|kept| mem::swap(&mut permit.held, &mut kept.permit.held));
        set_long_wait(Some(TOLD));
        let done = work();
        set_long_wait(None);
        with_threads(|kept| {
            mem::swap(&mut permit.held, &mut kept.permit.held);
            let waited = mem::take(&mut kept.permit.waited);
            permit.waited = permit.waited.saturating_add(waited);
        });
        done
    }
}

impl Drop for Waits {
    fn drop(&mut self) {
        set_long_wait(self.before);
        // A thread past its end has dropped its permit already.
        let _ = THREADS.try_with(|t| t.try_borrow_mut().map(|mut t| t.take()));
    }
}
