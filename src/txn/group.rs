//! \[DESIGN\] Group commit (RULES.md D25, D441, D740, D3964). The commits
//! whose records wait for a sync gather in one queue, each with a ticket
//! of its own. One thread of the database's, the flusher, syncs for them.
//! It syncs the log through the last record queued, and the sync's reach
//! covers every record appended before it began. It then marks each
//! commit covered durable in one pass over the clock, and wakes those
//! commits one ticket at a time. The commits that came while it synced,
//! and were not covered, are the next group, and it syncs for them at
//! once. So no committing thread syncs for others, and none waits to be
//! run to begin the next sync, as Aether's flush daemon takes the log's
//! flushes off the transactions' threads (Johnson et al., VLDB 2010).
//! No other thread wakes, so a group's waiters never crowd onto one lock
//! as a shared condition variable's would.
//!
//! The flusher starts with the first commit that waits for a sync, and
//! parks once none is queued. The next commit to queue wakes it. It ends
//! once it has parked `KEPT`, or once its database is gone, and the next
//! commit starts another. A commit whose flusher cannot be started syncs
//! for the queue itself, as the flusher would, until the queue is empty.
//!
//! The queue's lock is held only to add a commit or take a group, never
//! during the sync. So appends, commits and their waits go on while the log
//! syncs. A failed sync stops the database's changes (`logging.rs`). Every
//! commit it covers is woken and told, and none is marked durable.

use std::mem;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::thread::{self, Thread};
use std::time::{Duration, Instant};

use super::{Timestamp, Transactions};
use crate::error::{Code, Result, SqlError};
use crate::log::{Log, Lsn};
use crate::sync::lock_builtin;

/// A ticket's state while it waits for its group's sync.
const WAITING: u8 = 0;
/// Its commit record is durable.
const SYNCED: u8 = 2;
/// The sync failed.
const FAILED: u8 = 3;

/// \[DESIGN\] How long a waiting commit sleeps before it looks at its
/// ticket again, should a wake-up be missed. None is missed, because a
/// ticket is set before its thread is woken. So this only bounds the cost
/// of a defect.
const PARKED: Duration = Duration::from_millis(10);

/// \[DESIGN\] How long the flusher parks with no commit queued before it
/// ends. It is as long as the server's connection homes wait for a job,
/// which is as long as the runtime keeps an idle thread, so a database
/// idle that long gives its thread back as they do. It is fixed, not a
/// setting (RULES.md D36), as it is the shape of a hand-over between
/// threads, which no work tunes.
const KEPT: Duration = Duration::from_secs(10);

/// One commit's ticket, with its state and the thread to wake as it changes.
struct Ticket {
    state: AtomicU8,
    thread: Thread,
}

impl Ticket {
    /// A ticket of the calling thread, waiting.
    fn mine() -> Arc<Ticket> {
        Arc::new(Ticket { state: AtomicU8::new(WAITING), thread: thread::current() })
    }

    /// Sets the ticket's state, then wakes its thread. A thread woken before
    /// it looks finds the state set, and one woken after has a wake waiting.
    /// So none sleeps past its change.
    fn set(&self, state: u8) {
        self.state.store(state, Ordering::Release);
        self.thread.unpark();
    }

    /// Waits until the ticket leaves `WAITING`, and returns its state then.
    fn wait(&self) -> u8 {
        loop {
            let state = self.state.load(Ordering::Acquire);
            if state != WAITING {
                return state;
            }
            thread::park_timeout(PARKED);
        }
    }
}

/// A commit queued, with its log, its commit record's position, its commit
/// timestamp and its ticket.
struct Queued {
    log: Arc<dyn Log>,
    lsn: Lsn,
    at: Timestamp,
    ticket: Arc<Ticket>,
}

/// The commits waiting for a sync, and the flusher that syncs for them.
#[derive(Default)]
pub(super) struct Group {
    queue: Mutex<Queue>,
}

/// The queue of a group, under its lock.
#[derive(Default)]
struct Queue {
    /// The commits waiting, in the order they came.
    queued: Vec<Queued>,
    /// The flusher's thread, once it has started and until it ends.
    flusher: Option<Thread>,
    /// Whether a thread syncs for the queue, or is starting or woken to.
    /// A commit that finds it so has only to wait.
    flushing: bool,
}

/// What a commit queued does to have its group synced.
enum Queuing {
    /// A thread syncs for the queue already.
    Wait,
    /// The flusher is parked, and is woken.
    Wake(Thread),
    /// No flusher runs, so one is started.
    Start,
}

/// Whether `a` and `b` are one log.
fn same(a: &Arc<dyn Log>, b: &Arc<dyn Log>) -> bool {
    Arc::ptr_eq(a, b)
}

impl Transactions {
    /// Syncs the commit record at `lsn` of `log`, of the commit at `at`,
    /// in a group. It returns once the record is durable, with the commit
    /// marked so on the clock.
    ///
    /// # Errors
    ///
    /// As `taking_changes`. The log's, if the group's sync failed.
    pub(super) fn sync_in_group(self: &Arc<Self>, log: &Arc<dyn Log>, lsn: Lsn, at: Timestamp) -> Result<()> {
        self.taking_changes()?;
        let ticket = Ticket::mine();
        let queuing = {
            let mut queue = lock_builtin(&self.group.queue);
            queue.queued.push(Queued { log: Arc::clone(log), lsn, at, ticket: Arc::clone(&ticket) });
            if mem::replace(&mut queue.flushing, true) {
                Queuing::Wait
            } else {
                queue.flusher.clone().map_or(Queuing::Start, Queuing::Wake)
            }
        };
        match queuing {
            Queuing::Wait => {}
            Queuing::Wake(flusher) => flusher.unpark(),
            Queuing::Start => self.start_flusher(),
        }
        if ticket.wait() == SYNCED {
            return Ok(());
        }
        Err(self.stopped_by().unwrap_or_else(|| SqlError::new(Code::Io, "[DESIGN] the group's sync of the log failed")))
    }

    /// Starts the flusher. If it cannot be started, the calling commit
    /// syncs for the queue until it is empty, as the flusher would.
    fn start_flusher(self: &Arc<Self>) {
        let shared = Arc::downgrade(self);
        if crate::threads::flusher(move || flush(&shared)).is_err() {
            while self.flush_group() {}
        }
    }

    /// Syncs for one group. It syncs the log of the first commit queued
    /// through the last record of that log queued. It marks the commits
    /// covered durable, and wakes them. It returns whether there was a
    /// group. With none, the queue is left as none syncs for, and the next
    /// commit queued wakes the flusher.
    fn flush_group(&self) -> bool {
        let Some((log, through)) = self.group_through() else { return false };
        let reached = self.sync_reaching(&*log, through);
        let covered = {
            let mut queue = lock_builtin(&self.group.queue);
            let reach = reached.as_ref().map_or(Lsn(u64::MAX), |r| *r);
            let (covered, left): (Vec<Queued>, Vec<Queued>) =
                mem::take(&mut queue.queued).into_iter().partition(|q| same(&q.log, &log) && q.lsn < reach);
            queue.queued = left;
            covered
        };
        let state = if reached.is_ok() {
            self.clock.end_syncs(covered.iter().map(|q| q.at));
            SYNCED
        } else {
            FAILED
        };
        for queued in covered {
            queued.ticket.set(state);
        }
        true
    }

    /// The log of the first commit queued, and the last position of a
    /// commit record of it queued. The group's sync goes through there.
    /// With none queued, it is none, and no thread syncs for the queue
    /// from then.
    fn group_through(&self) -> Option<(Arc<dyn Log>, Lsn)> {
        let mut queue = lock_builtin(&self.group.queue);
        let Some(first) = queue.queued.first() else {
            queue.flushing = false;
            return None;
        };
        let log = Arc::clone(&first.log);
        let through = queue.queued.iter().filter(|q| same(&q.log, &log)).map(|q| q.lsn).max()?;
        Some((log, through))
    }
}

/// The flusher's work. It names its thread as the one to wake first, so
/// no commit is told to wake a flusher not yet named or already ended. It
/// syncs each group as it comes, and parks while none is queued. It ends
/// once it has parked `KEPT` with none queued, or once its database is
/// gone. Its end is decided under the queue's lock.
fn flush(shared: &Weak<Transactions>) {
    if let Some(transactions) = shared.upgrade() {
        lock_builtin(&transactions.group.queue).flusher = Some(thread::current());
    }
    let mut idle_since = Instant::now();
    loop {
        let Some(transactions) = shared.upgrade() else { return };
        if transactions.flush_group() {
            idle_since = Instant::now();
            continue;
        }
        {
            let mut queue = lock_builtin(&transactions.group.queue);
            if queue.flushing {
                continue;
            }
            if idle_since.elapsed() >= KEPT {
                queue.flusher = None;
                return;
            }
        }
        drop(transactions);
        thread::park_timeout(KEPT);
    }
}

// Unit tests of grouping, the flusher's syncs and its end, and a failed
// sync (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use std::sync::Condvar;
    use std::sync::atomic::{AtomicBool, AtomicUsize};

    use super::*;
    use crate::log::{LogCapabilities, MemoryLog, Records};

    /// A log in memory whose syncs are counted, wait while it is held, and
    /// fail while it is failing.
    #[derive(Default)]
    struct Gated {
        inner: MemoryLog,
        held: Mutex<bool>,
        opened: Condvar,
        syncs: AtomicUsize,
        failing: AtomicBool,
        on: Mutex<Vec<thread::ThreadId>>,
    }

    impl Gated {
        fn hold(&self, held: bool) {
            *lock_builtin(&self.held) = held;
            self.opened.notify_all();
        }
    }

    impl Log for Gated {
        fn capabilities(&self) -> LogCapabilities {
            LogCapabilities { durable: true }
        }
        fn append(&self, record: &[u8]) -> Result<Lsn> {
            self.inner.append(record)
        }
        fn sync(&self, through: Lsn) -> Result<()> {
            self.syncs.fetch_add(1, Ordering::SeqCst);
            lock_builtin(&self.on).push(thread::current().id());
            let mut held = lock_builtin(&self.held);
            while *held {
                held = self.opened.wait(held).unwrap_or_else(std::sync::PoisonError::into_inner);
            }
            if self.failing.load(Ordering::SeqCst) {
                return Err(SqlError::new(Code::Io, "[DESIGN] failing"));
            }
            self.inner.sync(through)
        }
        fn read_from(&self, from: Lsn) -> Records<'_> {
            self.inner.read_from(from)
        }
        fn truncate_before(&self, before: Lsn) -> Result<()> {
            self.inner.truncate_before(before)
        }
        fn end(&self) -> Lsn {
            self.inner.end()
        }

        fn bytes_between(&self, from: Lsn, to: Lsn) -> u64 {
            self.inner.bytes_between(from, to)
        }
    }

    /// `n` commits' records in `log`, and their commit timestamps, ended
    /// and not durable.
    fn appended(shared: &Transactions, log: &Arc<dyn Log>, n: usize) -> Vec<(Lsn, Timestamp)> {
        (0..n)
            .map(|_| {
                let at = shared.clock.take_commit();
                shared.clock.end_commit(at);
                (log.append(b"commit").unwrap(), at)
            })
            .collect()
    }

    /// What each of `n` commits was told, synced in a group. The first
    /// is synced alone while the others queue behind it.
    fn grouped(shared: &Arc<Transactions>, gated: &Arc<Gated>, n: usize) -> Vec<Result<()>> {
        let log: Arc<dyn Log> = Arc::<Gated>::clone(gated);
        let commits = appended(shared, &log, n);
        gated.hold(true);
        thread::scope(|scope| {
            let (log, commits) = (&log, &commits);
            let sync = move |i: usize| move || commits.get(i).map(|&(lsn, at)| shared.sync_in_group(log, lsn, at)).unwrap();
            let first = scope.spawn(sync(0));
            while gated.syncs.load(Ordering::SeqCst) == 0 {
                thread::yield_now();
            }
            let rest: Vec<_> = (1..n).map(|i| scope.spawn(sync(i))).collect();
            while lock_builtin(&shared.group.queue).queued.len() < n {
                thread::yield_now();
            }
            assert_eq!(shared.clock.durable(), 0, "none synced yet");
            gated.hold(false);
            let mut told = vec![first.join().unwrap()];
            told.extend(rest.into_iter().map(|r| r.join().unwrap()));
            told
        })
    }

    /// Whether no thread syncs for the queue and none is queued, once the
    /// flusher has looked at the queue again after its last group.
    fn settled(shared: &Transactions) -> bool {
        for _ in 0..1000_u32 {
            let queue = lock_builtin(&shared.group.queue);
            if queue.queued.is_empty() && !queue.flushing {
                return true;
            }
            drop(queue);
            thread::sleep(Duration::from_millis(1));
        }
        false
    }

    /// Verifies: [DESIGN] RULES.md D441, D740, D3964. The flusher syncs
    /// the first commit alone. The two that queue while it syncs are synced
    /// together next. So three commits take two syncs, all are durable, and
    /// none is left queued, with no thread syncing.
    #[test]
    fn commits_that_come_during_a_sync_share_the_next() {
        let shared = Arc::new(Transactions::default());
        let gated = Arc::new(Gated::default());
        let told = grouped(&shared, &gated, 3);
        assert!(told.iter().all(Result::is_ok), "{told:?}");
        assert_eq!(gated.syncs.load(Ordering::SeqCst), 2);
        assert_eq!(shared.clock.durable(), 3);
        assert!(settled(&shared));
    }

    /// Verifies: [DESIGN] RULES.md D740, D3964. Sixty-four commits, one
    /// synced alone while the log holds the sync and sixty-three queued
    /// behind it, all end on the next single sync. The flusher's next group
    /// is every commit that came while the first sync ran, however many
    /// came. So the sixty-four take two syncs, all are durable, and none is
    /// left queued, with no thread syncing.
    #[test]
    fn every_commit_that_waits_on_a_held_sync_ends_on_the_next() {
        let shared = Arc::new(Transactions::default());
        let gated = Arc::new(Gated::default());
        let told = grouped(&shared, &gated, 64);
        assert!(told.iter().all(Result::is_ok), "{told:?}");
        assert_eq!(gated.syncs.load(Ordering::SeqCst), 2, "the held sync, then one for the other sixty-three");
        assert_eq!(shared.clock.durable(), 64);
        assert!(settled(&shared));
    }

    /// Verifies: [DESIGN] RULES.md D25, D441, D740. A failed sync fails
    /// every commit it was to make durable, and none is marked so. The
    /// database takes no change after. The commits queued behind it fail
    /// with it, never claimed durable by a later sync.
    #[test]
    fn a_failed_sync_fails_its_group_and_the_next() {
        let shared = Arc::new(Transactions::default());
        let gated = Arc::new(Gated::default());
        gated.failing.store(true, Ordering::SeqCst);
        let told = grouped(&shared, &gated, 3);
        assert!(told.iter().all(Result::is_err), "{told:?}");
        assert_eq!(shared.clock.durable(), 0);
        assert!(shared.taking_changes().is_err());
        assert!(settled(&shared));
    }

    /// Verifies: [DESIGN] RULES.md D3964. The flusher is one thread, of the
    /// name the thread manager gives it, and no commit syncs. A commit
    /// queued once it has synced the last group and parked wakes it, so
    /// each of three commits, one after another, is synced on the flusher's
    /// thread, which is the same thread each time.
    #[test]
    fn one_flusher_syncs_each_commit() {
        let shared = Arc::new(Transactions::default());
        let gated = Arc::new(Gated::default());
        let log: Arc<dyn Log> = Arc::<Gated>::clone(&gated);
        for (lsn, at) in appended(&shared, &log, 3) {
            shared.sync_in_group(&log, lsn, at).unwrap();
            assert!(settled(&shared));
        }
        assert_eq!(gated.syncs.load(Ordering::SeqCst), 3);
        assert_eq!(shared.clock.durable(), 3);
        let flusher = lock_builtin(&shared.group.queue).flusher.clone().unwrap();
        assert_eq!(flusher.name(), Some("turborel-flusher"));
        assert_eq!(*lock_builtin(&gated.on), vec![flusher.id(); 3]);
    }
}
