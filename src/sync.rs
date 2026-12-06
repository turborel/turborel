//! \[DESIGN\] Locks on state that threads share (RULES.md D27, R-ERR-4).
//!
//! A `std` lock is poisoned when a thread panics while holding it, as the
//! data it guards may be half changed. Production code does not panic
//! (R-ERR-1), so poisoning means a plug-in panicked. Taking a poisoned lock
//! is reported as SQLCODE -910 rather than unwrapped, so the database
//! refuses to go on with state it cannot trust.
//!
//! It also holds the gate a checkpoint shuts (`Gate`), the stripe of each
//! thread (`thread_stripe`), a value alone on its cache lines (`Alone`,
//! `sync/alone.rs`), and a condition variable that counts its waiters
//! (`Signal`, `sync/signal.rs`), and a count its threads add to by
//! stripe and its reader sums (`Summed`, `sync/summed.rs`).

use std::sync::{Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

use crate::error::{Code, SqlError};

mod alone;
mod signal;
mod summed;

pub(crate) use alone::Alone;
pub(crate) use signal::Signal;
pub(crate) use summed::{Summed, Sums};

/// The error for a lock whose holder panicked. A condition variable's wait
/// maps its error through it too.
pub(crate) fn poisoned<T>(_: PoisonError<T>) -> SqlError {
    SqlError::new(Code::Api, "[DESIGN] a thread panicked while it held shared state, which may be inconsistent (RULES.md D27)")
}

/// Locks `mutex`.
///
/// # Errors
///
/// SQLCODE -910 if a thread panicked while holding it.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> Result<MutexGuard<'_, T>, SqlError> {
    mutex.lock().map_err(poisoned)
}

/// Takes `lock` for reading.
///
/// # Errors
///
/// SQLCODE -910 if a thread panicked while writing it.
pub(crate) fn read<T>(lock: &RwLock<T>) -> Result<RwLockReadGuard<'_, T>, SqlError> {
    lock.read().map_err(poisoned)
}

/// Takes `lock` for writing.
///
/// # Errors
///
/// SQLCODE -910 if a thread panicked while writing it.
pub(crate) fn write<T>(lock: &RwLock<T>) -> Result<RwLockWriteGuard<'_, T>, SqlError> {
    lock.write().map_err(poisoned)
}

/// Locks a mutex of a built-in engine or index that runs no plug-in code
/// while holding it, so no panic can poison it. If one somehow did, the
/// data is used as it is. It serves methods whose signature cannot report
/// an error.
pub(crate) fn lock_builtin<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Takes for reading a read-write lock of a built-in engine or index that
/// runs no plug-in code while holding it, as `lock_builtin` does a mutex.
pub(crate) fn read_builtin<T>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(PoisonError::into_inner)
}

/// Takes for writing a read-write lock of a built-in engine or index that
/// runs no plug-in code while holding it, as `lock_builtin` does a mutex.
pub(crate) fn write_builtin<T>(lock: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    lock.write().unwrap_or_else(PoisonError::into_inner)
}

// Unit tests that a lock poisoned by a panicking thread is reported, not
// unwrapped (RULES.md R-ERR-1, R-TEST-2 robustness).
#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex, RwLock};
    use std::thread;

    use super::*;

    /// Runs `hold`, which panics while holding a lock, on another thread.
    fn poison(hold: impl FnOnce() + Send + 'static) {
        assert!(thread::spawn(hold).join().is_err(), "the holder panicked");
    }

    /// Verifies: [DESIGN] RULES.md D27. Taking a mutex or a read-write lock
    /// whose holder panicked gives SQLCODE -910. A built-in's own lock is
    /// used as it is.
    #[test]
    fn poisoned_locks_are_reported() {
        let mutex = Arc::new(Mutex::new(0_u8));
        let held = Arc::clone(&mutex);
        poison(move || drop((held.lock(), panic_now())));
        assert_eq!(lock(&mutex).err().map(|e| e.code), Some(Code::Api));
        assert_eq!(*lock_builtin(&mutex), 0);

        let rw = Arc::new(RwLock::new(0_u8));
        let writer = Arc::clone(&rw);
        poison(move || drop((writer.write(), panic_now())));
        assert_eq!(read(&rw).err().map(|e| e.code), Some(Code::Api));
        assert_eq!(write(&rw).err().map(|e| e.code), Some(Code::Api));
    }

    /// Panics, as a plug-in might.
    fn panic_now() {
        panic!("a plug-in panicked");
    }
    /// Verifies: [DESIGN] RULES.md D3893. A structure every running thread
    /// takes has sixteen stripes for each processor online, a power of two
    /// within its least and most. The gate has as many, and each thread
    /// takes one of them.
    #[test]
    fn stripes_follow_the_processors_within_their_bounds() {
        let online = crate::threads::online();
        let wanted = online.saturating_mul(STRIPES_A_THREAD).next_power_of_two();
        for (least, most) in [(16, 256), (64, 4096), (1, 1), (1_048_576_usize, 2_097_152_usize)] {
            let stripes = stripes_between(least, most);
            assert_eq!(stripes, wanted.clamp(least, most), "{least} to {most} on {online}");
            assert!(stripes.is_power_of_two());
        }
        let (least, most) = GATE_STRIPES;
        let gate = Gate::default();
        assert_eq!(gate.stripes.len(), stripes_between(least, most));
        assert!(stripe_of(gate.stripes.len()) < gate.stripes.len());
        drop(gate.enter());
        drop(gate.shut());
    }
}

/// \[DESIGN\] (RULES.md D3893) The share of its stripes a structure
/// every running thread takes gives each thread, so a thread meets another
/// on its stripe with the odds of the other running threads over the
/// stripes, under one in sixteen. That is the bound the node locks of a
/// graph index are sized by (`engine/hnsw/stripe.rs`).
const STRIPES_A_THREAD: usize = 16;

/// \[DESIGN\] (RULES.md D3893) The stripes of a structure every running
/// thread takes, `STRIPES_A_THREAD` for each processor online, the most
/// the process may run on at once (RULES.md D2520), as a power of two from
/// `least` to `most`. The processors are counted once, as the first
/// structure is made, since a structure is not made again as they change.
/// SERVER.WORKERS does not enter it. Workers past the processors wait for
/// one and take no stripe meanwhile, and fewer only make meetings rarer.
pub(crate) fn stripes_between(least: usize, most: usize) -> usize {
    static ONLINE: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let online = *ONLINE.get_or_init(crate::threads::online);
    online.saturating_mul(STRIPES_A_THREAD).checked_next_power_of_two().unwrap_or(most).max(least).min(most)
}

/// \[DESIGN\] (RULES.md D795, D3893) The fewest and most stripes of a
/// `Gate`. Stripes are given to threads in turn, so any run of as many
/// threads made one after another shares none, and the sixty-four it had
/// are kept as the least. The price is paid by the exclusive holder alone.
/// A checkpoint or an index build takes one lock for each stripe as it
/// publishes, under a millisecond for the most, rare next to the commits
/// that take one each.
const GATE_STRIPES: (usize, usize) = (64, 4096);

/// The number the next thread to take a stripe of anything is given.
static NEXT_THREAD: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

std::thread_local! {
    /// The gates this thread holds, by address. Taking one again is free.
    static HELD: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
    /// This thread's number, given in turn as it first takes a stripe.
    static THREAD: usize = NEXT_THREAD.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// \[DESIGN\] This thread's stripe of `stripes`. Threads are numbered in
/// turn, so any run of `stripes` threads takes as many stripes, none
/// shared, and threads at once take different ones.
pub(crate) fn stripe_of(stripes: usize) -> usize {
    THREAD.with(|&n| n.checked_rem(stripes).unwrap_or_default())
}

/// A stripe, alone on its cache line, so taking one never slows a thread
/// taking another.
#[repr(align(128))]
#[derive(Default)]
struct Stripe(RwLock<()>);

/// \[DESIGN\] A lock taken shared by every operation that changes what a
/// checkpoint writes, and exclusively by a checkpoint (`db/checkpoint.rs`)
/// and an index build as it publishes (`db/indexes.rs`). So neither sees an
/// operation half done. A shared holder takes one of several stripes,
/// given to its thread in turn, each on a cache line of its own. So holders
/// on different threads rarely meet. The exclusive holder takes them all,
/// in order. A thread holding the gate takes it again without waiting,
/// because a checkpoint waiting for it would otherwise wait for itself. It
/// guards no data, so a panic while holding it poisons nothing that matters.
pub(crate) struct Gate {
    stripes: Box<[Stripe]>,
}

impl Default for Gate {
    fn default() -> Self {
        let (least, most) = GATE_STRIPES;
        Gate { stripes: (0..stripes_between(least, most)).map(|_| Stripe::default()).collect() }
    }
}

/// The gate held shared, until dropped.
pub(crate) struct Entered<'a> {
    held: Option<(usize, RwLockReadGuard<'a, ()>)>,
}

impl Drop for Entered<'_> {
    fn drop(&mut self) {
        if let Some((gate, _)) = &self.held {
            released(*gate);
        }
    }
}

/// The gate held exclusively, until dropped. Its thread counts as holding
/// it, so taking it shared there does not wait.
pub(crate) struct Shut<'a> {
    gate: usize,
    _stripes: Vec<RwLockWriteGuard<'a, ()>>,
}

impl Drop for Shut<'_> {
    fn drop(&mut self) {
        released(self.gate);
    }
}

/// The gate at `gate` no longer held by this thread, once.
fn released(gate: usize) {
    HELD.with(|held| {
        let mut held = held.borrow_mut();
        if let Some(at) = held.iter().rposition(|g| *g == gate) {
            held.swap_remove(at);
        }
    });
}

impl Gate {
    fn address(&self) -> usize {
        std::ptr::from_ref(self).addr()
    }

    /// Takes the gate shared, unless this thread holds it already.
    pub(crate) fn enter(&self) -> Entered<'_> {
        let me = self.address();
        if HELD.with(|held| held.borrow().contains(&me)) {
            return Entered { held: None };
        }
        let Some(stripe) = self.stripes.get(stripe_of(self.stripes.len())) else { return Entered { held: None } };
        let guard = stripe.0.read().unwrap_or_else(PoisonError::into_inner);
        HELD.with(|held| held.borrow_mut().push(me));
        Entered { held: Some((me, guard)) }
    }

    /// Takes the gate exclusively, waiting for every shared holder. The
    /// thread must not hold it shared.
    pub(crate) fn shut(&self) -> Shut<'_> {
        let stripes = self.stripes.iter().map(|s| s.0.write().unwrap_or_else(PoisonError::into_inner)).collect();
        let gate = self.address();
        HELD.with(|held| held.borrow_mut().push(gate));
        Shut { gate, _stripes: stripes }
    }
}

/// \[DESIGN\] The thread's stripe of `stripes`, for counters and marks kept
/// by stripe, each on cache lines of its own. Stripes are given in turn as
/// threads first ask, so threads working at once seldom share one.
#[inline]
pub(crate) fn thread_stripe(stripes: usize) -> usize {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    thread_local! {
        static GIVEN: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    }
    let given = GIVEN.with(|given| {
        given.get().unwrap_or_else(|| {
            let next = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            given.set(Some(next));
            next
        })
    });
    given.checked_rem(stripes).unwrap_or_default()
}
