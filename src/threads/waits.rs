//! \[EXTENSION\] What a host is told as one of its threads begins and ends
//! a long wait in the engine (RULES.md D3830, D3832). A server bounds the
//! statements that run at once by its workers' permits (SERVER.WORKERS).
//! A thread that waits runs nothing meanwhile, so the server gives its
//! permit up for the wait and takes it again after, and another
//! connection's statement runs in its place.
//!
//! The waits told are two. A commit's wait for the log's sync lets more
//! commits join the group the next sync makes durable, as in the log flush
//! pipelining of Johnson et al., "Aether: A Scalable Approach to Logging",
//! VLDB 2010, where a thread waiting for its commit's flush does other
//! work (D3830). A wait for a lock, a table's or a row another
//! transaction changed, lets the transaction holding it run the request
//! that ends it, though more transactions wait for it than there are
//! workers (D3832). A statement's wait for another transaction's sync,
//! as it read that commit before it was durable, is told as a sync's, as
//! it too runs nothing (D3832).
//!
//! The host sets what it is told on the thread that runs its sessions'
//! statements (`set_long_wait`). A thread no host set tells nobody, as a
//! program's own threads do, and pays one read of a thread-local for it.
//! A wait's end is told only once the thread holds no latch of the
//! engine's another thread needs, so a host may block in `ends`. A wait
//! within another, as a commit's wait for the durable timestamp within its
//! wait for its sync, is the outer wait's own, and tells nothing more.

use std::cell::Cell;

/// \[EXTENSION\] The kind of a long wait, as INFORMATION_SCHEMA.CONNECTIONS
/// names it in WAITING_ON.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitKind {
    /// A wait for the log's sync and the durable timestamp, a commit's or
    /// that of a statement which read a commit not yet durable, IO.
    Sync,
    /// A wait for a table's lock, or for the end of the transaction that
    /// changed a row, LOCK.
    Lock,
}

/// \[EXTENSION\] What a host does as a thread of its begins and ends a long
/// wait. Each is a function of the thread alone, called on it with the
/// wait's kind, so a host keeps what it gives up in its own thread-local
/// state.
#[derive(Debug, Clone, Copy)]
pub struct LongWait {
    /// Called as the wait begins. It must not block, as the thread may hold
    /// the latch of the lock it waits for, let go while it sleeps.
    pub begins: fn(WaitKind),
    /// Called as the wait ends, whether it succeeded, failed or timed out,
    /// before the thread goes on with the session's work and with no latch
    /// of the engine's held. It may block.
    pub ends: fn(WaitKind),
}

std::thread_local! {
    /// What this thread's host is told, if a host set it.
    static TOLD: Cell<Option<LongWait>> = const { Cell::new(None) };
    /// How many long waits this thread is within, the outermost alone told.
    static WITHIN: Cell<u32> = const { Cell::new(0) };
}

/// \[EXTENSION\] Has `told` told of this thread's long waits from now on,
/// or nobody for none, and returns what was told before. The thread is
/// taken as within no wait, so a wait a panic left unended tells no more
/// of the next.
pub fn set_long_wait(told: Option<LongWait>) -> Option<LongWait> {
    within(|_| 0);
    // A thread past its end tells nobody, and was told nothing.
    TOLD.try_with(|t| t.replace(told)).ok().flatten()
}

/// What this thread's host is told, if a host set it.
fn told() -> Option<LongWait> {
    TOLD.try_with(Cell::get).ok().flatten()
}

/// `wait`, this thread's long wait of `kind`, with its host told as it
/// begins and ends.
pub(crate) fn waiting<T>(kind: WaitKind, wait: impl FnOnce() -> T) -> T {
    if told().is_none() {
        return wait();
    }
    wait_begins(kind);
    let waited = wait();
    wait_ends(kind);
    waited
}

/// Tells this thread's host a long wait of `kind` begins, unless it is
/// within another, for a wait whose end is told apart, by `wait_ends`,
/// once the latch it began under is let go.
pub(crate) fn wait_begins(kind: WaitKind) {
    if let Some(told) = told()
        && within(|w| w.saturating_add(1)) == 1
    {
        (told.begins)(kind);
    }
}

/// Tells this thread's host the long wait of `kind` `wait_begins` told has
/// ended, unless it was within another.
pub(crate) fn wait_ends(kind: WaitKind) {
    if let Some(told) = told()
        && within(|w| w.saturating_sub(1)) == 0
    {
        (told.ends)(kind);
    }
}

/// Moves how many long waits this thread is within by `by`, and returns
/// how many now. A thread past its end is within none.
fn within(by: impl FnOnce(u32) -> u32) -> u32 {
    WITHIN
        .try_with(|w| {
            let now = by(w.get());
            w.set(now);
            now
        })
        .unwrap_or(0)
}

// Unit tests of what a thread tells (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    std::thread_local! {
        /// What the test's host was told, in order.
        static HEARD: RefCell<Vec<(&'static str, WaitKind)>> = const { RefCell::new(Vec::new()) };
    }

    fn begins(kind: WaitKind) {
        HEARD.with(|h| h.borrow_mut().push(("begins", kind)));
    }

    fn ends(kind: WaitKind) {
        HEARD.with(|h| h.borrow_mut().push(("ends", kind)));
    }

    /// Verifies: [EXTENSION] RULES.md D3830, D3832. A thread whose host set
    /// what it is told tells it as its wait begins, before the wait, and as
    /// it ends, with the wait's kind and its answer kept. A wait told in two
    /// parts tells the same, and a wait within another tells nothing more.
    /// Set to none again, it tells nobody. Another
    /// thread, which no host set, tells nobody.
    #[test]
    fn a_thread_tells_its_host_around_a_long_wait() {
        let told = LongWait { begins, ends };
        assert!(set_long_wait(Some(told)).is_none());
        let waited = waiting(WaitKind::Sync, || HEARD.with(|h| h.borrow().len()));
        assert_eq!(waited, 1, "told it begins before the wait");
        wait_begins(WaitKind::Lock);
        wait_ends(WaitKind::Lock);
        waiting(WaitKind::Sync, || waiting(WaitKind::Sync, || ()));
        let heard = [
            ("begins", WaitKind::Sync),
            ("ends", WaitKind::Sync),
            ("begins", WaitKind::Lock),
            ("ends", WaitKind::Lock),
            ("begins", WaitKind::Sync),
            ("ends", WaitKind::Sync),
        ];
        assert_eq!(HEARD.with(|h| h.borrow().clone()), heard);
        assert!(set_long_wait(None).is_some(), "what was told before is given back");
        waiting(WaitKind::Sync, || ());
        wait_begins(WaitKind::Lock);
        assert_eq!(HEARD.with(|h| h.borrow().len()), 6, "nobody told once unset");
        std::thread::scope(|s| {
            s.spawn(|| {
                waiting(WaitKind::Lock, || ());
                assert!(HEARD.with(|h| h.borrow().is_empty()), "another thread tells nobody");
            });
        });
    }
}
