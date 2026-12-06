//! \[EXTENSION\] A worker's permit given up while a commit of the request
//! it runs waits for the log's sync, and taken again after (RULES.md
//! D3830). SERVER.WORKERS bounds the statements that run at once so that
//! the processors are kept busy and no more. A commit waiting for its
//! group's sync runs nothing, and holds no lock (D441). Were it to keep
//! its permit, the commits waiting at once could never be more than the
//! workers, and every group the log syncs would be as narrow, however many
//! clients commit. So a commit's wait gives the permit up, another
//! connection's statement runs in its place, and its commit may join the
//! group the next sync makes durable. That is the log flush pipelining of
//! Johnson et al., "Aether: A Scalable Approach to Logging", VLDB 2010,
//! where a thread waiting for its commit's flush leaves its processor to
//! other work.
//!
//! The engine tells the thread as the wait begins and ends
//! (`turborel::threads::SyncWait`), with no way to reach the request's
//! permit. So while a worker runs a connection's requests (`Loan::run`),
//! the thread keeps a permit of its own in a thread-local (`Syncs`), and
//! each request's hold is moved into it as the request runs and back as it
//! ends. The thread's permit is made once for all the requests of the
//! loan, as the loan's own permit is, and let go as the loan ends, so a
//! request clones nothing every worker shares and no thread keeps the
//! database once its loan is done.

use std::cell::{Cell, RefCell};
use std::mem;
use std::sync::Arc;
use std::time::Duration;

use tokio::runtime::Handle;
use turborel::threads::{SyncWait, set_sync_wait};

use super::Permit;

std::thread_local! {
    /// The permit of this thread while a worker runs a connection's
    /// requests on it, holding the hold of the request it runs
    /// (`Syncs::lent`).
    static THREADS: RefCell<Option<Permit>> = const { RefCell::new(None) };
    /// Whether the wait now under way gave the thread's permit up, so its
    /// end takes one again. A wait that gave none up takes none.
    static GAVE_UP: Cell<bool> = const { Cell::new(false) };
}

/// What the engine tells a worker's thread of a commit's wait for the
/// log's sync.
const TOLD: SyncWait = SyncWait { begins: sync_begins, ends: sync_ends };

/// The wait begins. The thread's permit is given up, if it holds one and
/// can take it again through the runtime, as a worker's thread always can.
fn sync_begins() {
    with_threads(|permit| {
        let gives = permit.held.is_some() && Handle::try_current().is_ok();
        if gives {
            permit.release();
        }
        // A thread past its end waits for nothing.
        let _ = GAVE_UP.try_with(|g| g.set(gives));
    });
}

/// The wait ends. The permit it gave up is taken again, once fewer
/// statements run than SERVER.WORKERS says, before the request goes on.
fn sync_ends() {
    let gave_up = GAVE_UP.try_with(|g| g.replace(false)).unwrap_or(false);
    let Some(handle) = gave_up.then(Handle::try_current).and_then(Result::ok) else { return };
    with_threads(|permit| permit.retake(&handle));
}

/// Runs `with` on the thread's permit, if it has one and none borrows it.
/// The engine tells the thread only while `Syncs::lent` runs, so it has
/// one then.
fn with_threads(with: impl FnOnce(&mut Permit)) {
    // A thread past its end runs no request, and has no permit.
    let _ = THREADS.try_with(|t| {
        if let Ok(mut t) = t.try_borrow_mut()
            && let Some(permit) = t.as_mut()
        {
            with(permit);
        }
    });
}

/// The thread's permit while a worker runs a connection's requests, and
/// what the engine tells the thread then. Dropped, the thread has no
/// permit, and the engine tells it what it told before. So a request that
/// panics leaves no hold on the thread.
pub(crate) struct Syncs {
    /// Whether the thread's permit was made, so requests are lent to it.
    kept: bool,
    /// What the engine told the thread before.
    before: Option<SyncWait>,
}

impl Syncs {
    /// The thread's permit, of the limit of `permit`.
    pub(crate) fn of(permit: &Permit) -> Syncs {
        let made = Permit {
            workers: Arc::clone(&permit.workers),
            shown: Arc::clone(&permit.shown),
            db: permit.db.clone(),
            held: None,
            waited: Duration::ZERO,
        };
        let kept = THREADS.try_with(|t| t.try_borrow_mut().map(|mut t| *t = Some(made)).is_ok()).unwrap_or(false);
        // Between its requests the engine tells the thread nothing.
        Syncs { kept, before: set_sync_wait(None) }
    }

    /// Runs `work`, a request of `permit`'s, with the permit given up while
    /// a commit of it waits for the log's sync and taken again once the
    /// sync ends, as the module's documentation says. Its wait for a worker
    /// then is the request's. The engine tells the thread only meanwhile.
    pub(crate) fn lent<T>(&self, permit: &mut Permit, work: impl FnOnce() -> T) -> T {
        if !self.kept {
            return work();
        }
        with_threads(|threads| mem::swap(&mut permit.held, &mut threads.held));
        set_sync_wait(Some(TOLD));
        let done = work();
        set_sync_wait(None);
        with_threads(|threads| {
            mem::swap(&mut permit.held, &mut threads.held);
            let waited = mem::take(&mut threads.waited);
            permit.waited = permit.waited.saturating_add(waited);
        });
        done
    }
}

impl Drop for Syncs {
    fn drop(&mut self) {
        set_sync_wait(self.before);
        // A thread past its end has dropped its permit already.
        let _ = THREADS.try_with(|t| t.try_borrow_mut().map(|mut t| t.take()));
    }
}
