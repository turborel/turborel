//! \[EXTENSION\] What a host is told as one of its threads waits for the
//! log's sync of a commit (RULES.md D3830). A server bounds the statements
//! that run at once by its workers' permits (SERVER.WORKERS). A commit
//! that waits for the log's sync runs nothing meanwhile, so the server
//! gives its permit up for the wait and takes it again after, and another
//! connection's statement runs in its place. More commits then join the
//! group the next sync makes durable, as in the log flush pipelining of
//! Johnson et al., "Aether: A Scalable Approach to Logging", VLDB 2010,
//! where a thread waiting for its commit's flush does other work.
//!
//! The host sets what it is told on the thread that runs its sessions'
//! statements (`set_sync_wait`). A thread no host set tells nobody, as a
//! program's own threads do, and pays one read of a thread-local for it.

use std::cell::Cell;

/// \[EXTENSION\] What a host does as a thread of its begins and ends a
/// wait for the log's sync of a commit. Each is a function of the thread
/// alone, called on it, so a host keeps what it gives up in its own
/// thread-local state.
#[derive(Debug, Clone, Copy)]
pub struct SyncWait {
    /// Called as the wait begins. The transaction holds no lock then
    /// (RULES.md D441).
    pub begins: fn(),
    /// Called as the wait ends, whether the sync succeeded or failed,
    /// before the thread goes on with the session's work.
    pub ends: fn(),
}

std::thread_local! {
    /// What this thread's host is told, if a host set it.
    static TOLD: Cell<Option<SyncWait>> = const { Cell::new(None) };
}

/// \[EXTENSION\] Has `told` told of this thread's waits for the log's sync
/// from now on, or nobody for none, and returns what was told before.
pub fn set_sync_wait(told: Option<SyncWait>) -> Option<SyncWait> {
    // A thread past its end tells nobody, and was told nothing.
    TOLD.try_with(|t| t.replace(told)).ok().flatten()
}

/// `wait`, this thread's wait for the log's sync, with its host told as it
/// begins and ends.
pub(crate) fn waiting_for_sync<T>(wait: impl FnOnce() -> T) -> T {
    let Some(told) = TOLD.try_with(Cell::get).ok().flatten() else { return wait() };
    (told.begins)();
    let waited = wait();
    (told.ends)();
    waited
}

// Unit tests of what a thread tells (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    std::thread_local! {
        /// What the test's host was told, in order.
        static HEARD: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) };
    }

    fn begins() {
        HEARD.with(|h| h.borrow_mut().push("begins"));
    }

    fn ends() {
        HEARD.with(|h| h.borrow_mut().push("ends"));
    }

    /// Verifies: [EXTENSION] RULES.md D3830. A thread whose host set what
    /// it is told tells it as its wait begins, before the wait, and as it
    /// ends, with the wait's answer kept. Set to none again, it tells
    /// nobody. Another thread, which no host set, tells nobody.
    #[test]
    fn a_thread_tells_its_host_around_a_wait_for_the_sync() {
        let told = SyncWait { begins, ends };
        assert!(set_sync_wait(Some(told)).is_none());
        let waited = waiting_for_sync(|| HEARD.with(|h| h.borrow().len()));
        assert_eq!(waited, 1, "told it begins before the wait");
        assert_eq!(HEARD.with(|h| h.borrow().clone()), ["begins", "ends"]);
        assert!(set_sync_wait(None).is_some(), "what was told before is given back");
        waiting_for_sync(|| ());
        assert_eq!(HEARD.with(|h| h.borrow().len()), 2, "nobody told once unset");
        std::thread::scope(|s| {
            s.spawn(|| {
                waiting_for_sync(|| ());
                assert!(HEARD.with(|h| h.borrow().is_empty()), "another thread tells nobody");
            });
        });
    }
}
