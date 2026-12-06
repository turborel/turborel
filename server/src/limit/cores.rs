//! \[EXTENSION\] The workers' permits shared out over the processors
//! (RULES.md D3962). A thread bound to one processor alone takes a permit
//! only while fewer than its processor's share are held by threads bound
//! there, as well as fewer than SERVER.WORKERS in all. A permit given back
//! on a processor wakes a waiter bound to it before any other.
//!
//! A limit counted over all processors is not work-conserving once the
//! threads cannot move. A request whose thread is bound to an idle
//! processor could wait for a permit that threads bound to another hold,
//! while they wait in turn for that one processor. Lozi et al., "The Linux
//! Scheduler: a Decade of Wasted Cores", EuroSys 2016, name the invariant
//! kept here, that no processor idles while a thread that could run on it
//! waits. Qin et al., "Arachne: Core-Aware Thread Management", OSDI 2018,
//! make each decision in terms of the cores, as here. The share is the
//! limit over the processors the process may use, rounded up, so the
//! bound on work in flight, which Schroeder et al., "How to Determine a
//! Good Multi-Programming Level for External Scheduling", ICDE 2006, set
//! for the whole, is kept for each processor.
//!
//! A thread free to move takes under the count of all alone. The system
//! moves it where a processor is free, so a share of one would only hold
//! it back. Whether a thread is bound is read from its affinity, at most
//! once in `BOUND_READ`, so a thread bound after it started is seen soon.

use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use tokio::sync::Notify;

/// How long a thread's answer to whether it is bound is kept before it is
/// read again. Binding is an operator's act and rare, and a read costs a
/// few system calls, so a second is soon enough and costs nothing per
/// request.
const BOUND_READ: Duration = Duration::from_secs(1);

std::thread_local! {
    /// Whether this thread was bound to one processor alone, and when that
    /// was read.
    static BOUND: Cell<Option<(Instant, bool)>> = const { Cell::new(None) };
}

/// Each processor's waiters, and how many processors share the limit.
pub(super) struct Cores {
    /// The processors the process may use, which the limit is shared over.
    allowed: usize,
    /// Each processor's waiters, woken as one given back there leaves room.
    wakes: Box<[Notify]>,
    /// How many wait on each processor.
    waiting: Box<[AtomicUsize]>,
}

impl Cores {
    /// Shares a limit over `allowed` processors, of numbers below `known`.
    pub(super) fn new(allowed: usize, known: usize) -> Cores {
        Cores {
            allowed: allowed.max(1),
            wakes: (0..known).map(|_| Notify::new()).collect(),
            waiting: (0..known).map(|_| AtomicUsize::new(0)).collect(),
        }
    }

    /// The processors of this machine, to share over those the process may
    /// use.
    pub(super) fn of_machine() -> Cores {
        let allowed = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
        Cores::new(allowed, turborel::threads::online().max(allowed))
    }

    /// How many each processor may hold of `limit`, the limit shared over
    /// them, rounded up.
    pub(super) fn share(&self, limit: usize) -> usize {
        limit.div_ceil(self.allowed)
    }

    /// `cpu`, if it is a processor these know.
    pub(super) fn known(&self, cpu: Option<usize>) -> Option<usize> {
        cpu.filter(|c| *c < self.wakes.len())
    }

    /// Wakes a waiter on `cpu`, if one waits there, and tells whether it
    /// did.
    pub(super) fn wake(&self, cpu: usize) -> bool {
        let waits = self.waiting.get(cpu).is_some_and(|w| w.load(Ordering::SeqCst) > 0);
        if let Some(wake) = self.wakes.get(cpu).filter(|_| waits) {
            wake.notify_one();
        }
        waits
    }

    /// What a waiter on `cpu` is woken by, counted waiting there until it is
    /// dropped.
    pub(super) fn waiter(&self, cpu: usize) -> Option<(&Notify, super::Waiting<'_>)> {
        let (wake, waiting) = (self.wakes.get(cpu)?, self.waiting.get(cpu)?);
        Some((wake, super::Waiting::of(waiting)))
    }
}

/// The processor the calling thread is bound to, if it is bound to one
/// alone and the system tells which (`turborel_cpu::current`).
pub(crate) fn bound_here() -> Option<usize> {
    let now = Instant::now();
    let bound = BOUND
        .try_with(|b| match b.get() {
            Some((read, bound)) if now.duration_since(read) < BOUND_READ => bound,
            _ => {
                let bound = std::thread::available_parallelism().is_ok_and(|n| n.get() == 1);
                b.set(Some((now, bound)));
                bound
            }
        })
        .unwrap_or(false);
    bound.then(turborel_cpu::current).flatten()
}
