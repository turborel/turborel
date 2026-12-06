//! \[DESIGN\] A limit on how many of something are held at once. It is read
//! anew each time one is taken, so a setting that changes moves it. Raised,
//! it lets more in as soon as one is taken or given back. Lowered, it lets
//! none in until enough are given back. A semaphore's permits are fixed, so
//! one would not do. A worker's permit (`Permit`) is one of the limit of
//! SERVER.WORKERS. It is given up while the worker waits on its client, and
//! while the request it runs waits for the log's sync or for a lock
//! (`limit/waits.rs`, RULES.md D3830, D3832), and taken again.
//!
//! The count held is one word, taken and given back by compare-and-swap
//! with no lock, and the ones waiting are counted on a word of their own
//! (RULES.md D4001). A wake goes out only while one waits, so a take and a
//! give back with none waiting write the held count's line alone. That is
//! the uncontended path of the futex-based locks of Drepper, "Futexes Are
//! Tricky" (2011), and of the acquire and release of Lea, "The
//! java.util.concurrent Synchronizer Framework" (Science of Computer
//! Programming, 2005): one atomic word holds the state, and only a thread
//! that must block meets the queue.
//!
//! No wake is lost. A waiter counts itself waiting and makes ready to be
//! woken before it reads the count held, and a give back lowers the count
//! before it reads whether one waits, each by sequentially consistent
//! operations. So of the two, either the give back reads the waiter
//! counted and wakes it, or the waiter reads the count the give back
//! lowered and takes one. A wake told before the waiter is registered is
//! kept by the `Notify` for the next to wait (`Notify::notify_one`). One
//! given back wakes one waiter, not every one, as only one can take it. A
//! waiter woken that finds none, because another took it first, waits
//! again. One dropped as it is woken passes the wake on. One taken that
//! leaves room wakes the next while one waits, so a limit raised lets in
//! as many as it allows.
//!
//! The ones waiting are counted alone on their cache lines. So a worker
//! that would give its permit up only to take it again at once keeps it
//! while none waits (`Permit::lend`, RULES.md D815). The busy workers that
//! SERVER shows are the count held, so taking a permit moves no other count
//! every worker shares.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use tokio::runtime::Handle;
use tokio::sync::Notify;
use turborel::db::Database;

use crate::settings::{WORKERS, count};
use crate::shown::{Counted, Shown};

#[cfg(test)]
mod hammer;
mod waits;
mod watched;

pub(crate) use waits::Waits;
use watched::Watched;

/// What is held, and who waits.
#[derive(Default)]
pub(crate) struct Limit {
    /// How many are held.
    held: Alone,
    freed: Notify,
    /// How many wait for one (`take`).
    waiting: Alone,
    /// The setting the limit is read from, as last read (`setting`).
    watched: Watched,
}

/// A count alone on its cache lines, so the workers reading it never take
/// a line another writes. It takes 128 bytes, a pair of 64-byte lines, as a
/// processor's adjacent-line prefetcher moves them (RULES.md D782).
#[repr(align(128))]
#[derive(Default)]
struct Alone(AtomicUsize);

/// One waiting, counted until it is dropped, once it has taken one or given
/// its wait up.
struct Waiting<'a>(&'a AtomicUsize);

impl<'a> Waiting<'a> {
    fn of(waiting: &'a AtomicUsize) -> Waiting<'a> {
        waiting.fetch_add(1, Ordering::SeqCst);
        Waiting(waiting)
    }
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// One held, given back when dropped.
pub(crate) struct Held(Arc<Limit>);

impl Limit {
    /// One, if fewer than `limit` are held.
    pub(crate) fn try_take(self: &Arc<Self>, limit: usize) -> Option<Held> {
        self.take_counting(limit, 0)
    }

    /// One, if fewer than `limit` are held, taken by one of `own` waiters
    /// counted, none or the one taking it. One taken that leaves room
    /// wakes the next, if more wait than `own`.
    fn take_counting(self: &Arc<Self>, limit: usize, own: usize) -> Option<Held> {
        let mut held = self.held.0.load(Ordering::SeqCst);
        loop {
            if held >= limit {
                return None;
            }
            match self.held.0.compare_exchange_weak(held, held.saturating_add(1), Ordering::SeqCst, Ordering::SeqCst) {
                Ok(_) => break,
                Err(now) => held = now,
            }
        }
        let room = held.saturating_add(1) < limit;
        if room && self.waiting.0.load(Ordering::SeqCst) > own {
            self.freed.notify_one();
        }
        Some(Held(Arc::clone(self)))
    }

    /// One, once fewer than `limit()` are held. The limit is read each time
    /// one is given back. Dropped as it waits, it is counted waiting no
    /// more, and a wake it was given passes to the next waiter
    /// (`Notified`'s drop).
    pub(crate) async fn take(self: &Arc<Self>, limit: impl Fn() -> usize) -> Held {
        let _waiting = Waiting::of(&self.waiting.0);
        loop {
            // Waiting is counted, and the wake made ready, before the count
            // is read, so one given back between the two is not missed.
            let freed = self.freed.notified();
            tokio::pin!(freed);
            freed.as_mut().enable();
            if let Some(held) = self.take_counting(limit(), 1) {
                return held;
            }
            freed.await;
        }
    }

    /// Whether one waits for one to be given back.
    pub(crate) fn wanted(&self) -> bool {
        self.waiting.0.load(Ordering::SeqCst) > 0
    }

    /// How many are held.
    pub(crate) fn held(&self) -> usize {
        self.held.0.load(Ordering::SeqCst)
    }

    /// \[DESIGN\] The whole-number setting `name` of `db`, read again only
    /// once `db` has published a snapshot since it was last read (RULES.md
    /// D4000). A limit reads one setting only, so the cache keeps one value.
    pub(crate) fn setting(&self, db: &Database, name: &str) -> usize {
        self.watched.read(db.publications(), || count(db, name))
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        self.0.held.0.fetch_sub(1, Ordering::SeqCst);
        if self.0.wanted() {
            self.0.freed.notify_one();
        }
    }
}

/// \[DESIGN\] A worker's permit to run a statement, one of SERVER.WORKERS.
/// It is counted busy while the worker holds it, as the count its limit
/// holds. It is given up while the worker waits on its client for the next
/// request. It is taken again for the request that came, counted waiting
/// until it is (`native/lent.rs`). It is given up too while the request
/// waits for the log's sync or for a lock (`Waits`, RULES.md D3830, D3832).
pub struct Permit {
    workers: Arc<Limit>,
    shown: Arc<Shown>,
    db: Database,
    held: Option<Held>,
    /// How long it waited as it was last taken, until told (`waited`).
    waited: Duration,
}

impl Permit {
    /// `held`, one of `workers`, as many as SERVER.WORKERS of `db` says,
    /// shown in `shown` while it waits.
    pub(crate) fn new(workers: &Arc<Limit>, shown: &Arc<Shown>, db: &Database, held: Held) -> Permit {
        Permit { workers: Arc::clone(workers), shown: Arc::clone(shown), db: db.clone(), held: Some(held), waited: Duration::ZERO }
    }

    /// One of `workers`, once fewer statements run than SERVER.WORKERS of
    /// `db` says. It is counted waiting in `shown` until then.
    pub(crate) async fn taken(workers: &Arc<Limit>, shown: &Arc<Shown>, db: &Database) -> Permit {
        let waiting = Counted::of(shown, |s| &s.waiting);
        let began = Instant::now();
        let held = workers.take(|| workers.setting(db, WORKERS)).await;
        drop(waiting);
        let mut permit = Permit::new(workers, shown, db, held);
        permit.waited = began.elapsed();
        permit
    }

    /// \[EXTENSION\] How long it waited as it was last taken, told once, as
    /// the request it runs counts it (`Session::waited_for_worker`,
    /// RULES.md D2543).
    pub fn waited(&mut self) -> Duration {
        std::mem::take(&mut self.waited)
    }

    /// Gives the permit up, for another statement.
    pub fn release(&mut self) {
        self.held = None;
    }

    /// Gives the permit up while its worker waits on its client, at most
    /// `lent::WAITED`, if another waits for one. Else it keeps it to run the
    /// request that comes, so a fast client's request takes nothing every
    /// worker shares (RULES.md D815). A waiter that comes meanwhile is let
    /// in once some worker ends its next request, or its wait.
    pub fn lend(&mut self) {
        if self.workers.wanted() {
            self.release();
        }
    }

    /// Takes a permit again, once fewer statements run than SERVER.WORKERS
    /// says. It waits on `handle`, the runtime's, from a thread apart from
    /// it.
    pub fn retake(&mut self, handle: &Handle) {
        if self.held.is_some() {
            return;
        }
        let most = || self.workers.setting(&self.db, WORKERS);
        let held = self.workers.try_take(most()).unwrap_or_else(|| {
            let _waiting = Counted::of(&self.shown, |s| &s.waiting);
            let began = Instant::now();
            let held = handle.block_on(self.workers.take(most));
            self.waited = began.elapsed();
            held
        });
        self.held = Some(held);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// Verifies: [DESIGN] RULES.md D42. No more are held than the limit. One
    /// given back lets a waiter in. A limit raised lets more in, read when
    /// one is taken. A limit lowered lets none in until enough are given
    /// back.
    #[test]
    fn a_limit_is_read_each_time_one_is_taken() {
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let limit = Arc::new(Limit::default());
        let first = limit.try_take(1).unwrap();
        assert!(limit.try_take(1).is_none());
        let allowed = Arc::new(AtomicUsize::new(1));
        let reader = Arc::clone(&allowed);
        let second = runtime.block_on(async {
            let waiting = tokio::spawn({
                let limit = Arc::clone(&limit);
                async move { limit.take(move || reader.load(Ordering::SeqCst)).await }
            });
            // The waiter runs, and waits, before the first is given back.
            tokio::task::yield_now().await;
            assert!(!waiting.is_finished());
            drop(first);
            waiting.await.unwrap()
        });
        assert_eq!(limit.held(), 1);
        allowed.store(3, Ordering::SeqCst);
        let third = runtime.block_on(limit.take(|| allowed.load(Ordering::SeqCst)));
        assert_eq!(limit.held(), 2);
        assert!(limit.try_take(2).is_none(), "lowered");
        drop((second, third));
        assert_eq!(limit.held(), 0);
        assert!(limit.try_take(2).is_some());
    }

    /// How many of two waiters on a limit of one, held, are let in as the
    /// one held is given back, the limit `raised` meanwhile.
    fn let_in(runtime: &tokio::runtime::Runtime, raised: usize) -> usize {
        let limit = Arc::new(Limit::default());
        let allowed = Arc::new(AtomicUsize::new(1));
        let first = limit.try_take(1).unwrap();
        let wait = || {
            let (limit, allowed) = (Arc::clone(&limit), Arc::clone(&allowed));
            async move { limit.take(move || allowed.load(Ordering::SeqCst)).await }
        };
        runtime.block_on(async {
            let waiters = [tokio::spawn(wait()), tokio::spawn(wait())];
            tokio::task::yield_now().await;
            assert!(waiters.iter().all(|w| !w.is_finished()), "both wait");
            allowed.store(raised, Ordering::SeqCst);
            drop(first);
            for _ in 0_u8..4 {
                tokio::task::yield_now().await;
            }
            let finished = waiters.iter().filter(|w| w.is_finished()).count();
            waiters.iter().for_each(tokio::task::JoinHandle::abort);
            finished
        })
    }

    /// Verifies: [DESIGN] RULES.md D42. One given back lets in one of two
    /// waiters, and the other waits still. With the limit raised meanwhile,
    /// the one let in leaves room and lets the other in too. MC/DC of the
    /// wake on a take is room left (the second let in) against none left
    /// (it waits).
    #[test]
    fn one_given_back_lets_in_one_waiter_and_room_left_the_next() {
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        assert_eq!(let_in(&runtime, 1), 1_usize, "no room left");
        assert_eq!(let_in(&runtime, 2), 2_usize, "room left");
    }

    /// Verifies: [DESIGN] RULES.md D815. A worker lending its permit keeps
    /// it while none waits for one, taking nothing every worker shares. It
    /// gives it up once one waits, which lets the waiter in. MC/DC of
    /// lending is wanted against not.
    #[test]
    fn a_permit_lent_is_kept_while_none_waits() {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (workers, shown, db) = (Arc::new(Limit::default()), Arc::new(Shown::default()), Database::new());
        let mut permit = Permit::new(&workers, &shown, &db, workers.try_take(1).unwrap());
        assert!(!workers.wanted());
        permit.lend();
        assert_eq!(workers.held(), 1, "kept: none waits");
        runtime.block_on(async {
            let waiter = tokio::spawn({
                let workers = Arc::clone(&workers);
                async move { workers.take(|| 1).await }
            });
            tokio::task::yield_now().await;
            assert!(workers.wanted(), "one waits");
            permit.lend();
            let taken = waiter.await.unwrap();
            assert!(!workers.wanted(), "let in");
            drop(taken);
        });
        assert_eq!(workers.held(), 0);
    }
}
