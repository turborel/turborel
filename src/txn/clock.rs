//! \[DESIGN\] The database's logical clock (RULES.md D29). It gives
//! transaction ids, commit timestamps, the durable timestamp snapshots read
//! at, and the horizon, which is the oldest open snapshot. Every
//! transaction uses it, so it takes no global lock. Transactions writing
//! tables of their own would otherwise all wait on that one lock.
//!
//! * Ids come from one counter. They are unique, 64 apart and in the order
//!   transactions begin (RULES.md D844). They order nothing against
//!   timestamps.
//! * Commit timestamps come from another counter, so they are dense. A
//!   commit that ends marks its timestamp in a ring. Whichever commit ends
//!   advances the stable timestamp over the marked ones by
//!   compare-and-swap. Below the stable timestamp every commit has ended. A
//!   commit waits only if the ring would wrap onto one not yet durable,
//!   with `RING` commits under way.
//! * The durable timestamp is the one below which every commit has also
//!   been made durable. Its commit record was synced or needed no sync. It
//!   is kept in a second ring, as the stable timestamp is (RULES.md D441).
//!   A snapshot is one read of it, so no reader sees a commit a crash could
//!   lose. A commit replies once the durable timestamp reaches its own. A
//!   failed sync halts it, as it halts the database's changes.
//! * Open snapshots are counted in stripes chosen by the transaction's id.
//!   Each stripe has its own lock and keeps its oldest snapshot in an
//!   atomic too. The horizon is the durable timestamp, read first, then the
//!   least of the stripes' atomics, read without locks. A beginning
//!   transaction sets its stripe's atomic to 0 before it reads the durable
//!   timestamp. So a horizon read meanwhile sees 0 and nothing is
//!   collected, or it comes after the snapshot is counted. A transaction
//!   that moves to a new snapshot (READ COMMITTED) does so the same way.

use std::collections::BTreeMap;
use std::mem;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::thread::{self, Thread};
use std::time::Duration;

use super::{Timestamp, TxId};
use crate::sync::{Alone, lock_builtin, thread_stripe};

mod follow;

/// Commits that may be under way at once before one waits.
const RING: u64 = 4096;
/// Stripes of the open snapshots.
const STRIPES: u64 = 32;
/// \[DESIGN\] (RULES.md D844, D3893) The least and most gap between the
/// ids of transactions begun one after another, sized as a clock is made
/// (`sync::stripes_between`). An id's last bits are its thread's stripe,
/// and the registries by id (`row_waits.rs`, `stop.rs`, `locks/fast.rs`)
/// have counts dividing the least, so its shard of those is its thread's.
/// No id is read for its stride, so a database opened elsewhere goes on
/// past its ids with its own. The 2^52 ids left by the most cannot run out.
const ID_STRIDES: (usize, usize) = (64, 4096);
/// A stripe with no snapshot.
const NONE: u64 = u64::MAX;
/// How long a wait for the durable timestamp sleeps before it looks again,
/// should a wake-up be missed. None is missed, because a waiter is counted
/// before it looks. So this only bounds the cost of a defect.
const DURABLE_POLL: Duration = Duration::from_millis(10);

/// One stripe of the open snapshots, alone on its cache lines.
#[repr(align(128))]
struct Stripe {
    /// Each snapshot, with how many open transactions have it.
    snapshots: Mutex<BTreeMap<Timestamp, usize>>,
    /// The oldest of them, `NONE` for none, 0 while one is being added.
    oldest: AtomicU64,
    /// The transactions of the stripe begun and not yet dropped
    /// (`Transactions::active`). They are counted here, on a line only the
    /// stripe's threads write, not on one every thread writes.
    active: AtomicUsize,
}

/// \[DESIGN\] The logical clock.
///
/// The counters every transaction or commit writes, and the timestamps
/// every snapshot reads, are each alone on their cache lines (RULES.md
/// D782). So a transaction taking an id moves no line a snapshot reads.
pub(super) struct Clock {
    /// The next transaction id, before its thread's stripe is added.
    next_id: Alone<AtomicU64>,
    /// The gap between ids begun one after another (`ID_STRIDES`).
    stride: u64,
    /// The next commit timestamp.
    next_commit: Alone<AtomicU64>,
    /// The timestamp below which every commit has ended.
    stable: Alone<AtomicU64>,
    /// For each commit timestamp modulo `RING`, the last one that ended.
    ended: Box<[AtomicU64]>,
    /// The timestamp below which every commit is also durable.
    durable: Alone<AtomicU64>,
    /// For each commit timestamp modulo `RING`, the last one made durable.
    synced: Box<[AtomicU64]>,
    /// Whether a sync failed. If so the durable timestamp moves no more.
    halted: AtomicBool,
    /// The threads waiting for the durable timestamp, by the timestamp each
    /// waits for. Each is woken alone, once the durable timestamp reaches
    /// its own (RULES.md D740).
    waits: Mutex<BTreeMap<Timestamp, Vec<Thread>>>,
    /// How many threads `waits` holds.
    waiting: AtomicUsize,
    /// The stripes of the open snapshots.
    stripes: Box<[Stripe]>,
    /// The wall time of the last commit given one (`commit_wall`), in
    /// microseconds from 1970; `i64::MIN` before the first.
    wall: Alone<AtomicI64>,
    /// The highest horizon given (RULES.md D1505). A read at a snapshot
    /// given it begins only at or past it (`clock/follow.rs`).
    last_horizon: AtomicU64,
    /// The highest commit timestamp whose commit record was appended
    /// (RULES.md D1501).
    appended: Alone<AtomicU64>,
    /// Whether it follows the timestamps of a log another replica writes
    /// (RULES.md D1503). Its stable and durable timestamps are then the
    /// covered one, and it gives no commit timestamp of its own.
    following: AtomicBool,
    /// The highest commit timestamp a followed log named.
    seen: AtomicU64,
}

impl Clock {
    /// A clock whose first transaction id is `first`.
    pub(super) fn new(first: TxId) -> Clock {
        let (least, most) = ID_STRIDES;
        let stride = u64::try_from(crate::sync::stripes_between(least, most)).unwrap_or(1_u64 << 6);
        Clock {
            next_id: Alone(AtomicU64::new(stride_after(first, stride))),
            stride,
            next_commit: Alone(AtomicU64::new(1)),
            stable: Alone(AtomicU64::new(0)),
            ended: (0..RING).map(|_| AtomicU64::new(0)).collect(),
            durable: Alone(AtomicU64::new(0)),
            synced: (0..RING).map(|_| AtomicU64::new(0)).collect(),
            halted: AtomicBool::new(false),
            waits: Mutex::new(BTreeMap::new()),
            waiting: AtomicUsize::new(0),
            stripes: (0..STRIPES)
                .map(|_| Stripe { snapshots: Mutex::new(BTreeMap::new()), oldest: AtomicU64::new(NONE), active: AtomicUsize::new(0) })
                .collect(),
            wall: Alone(AtomicI64::new(i64::MIN)),
            last_horizon: AtomicU64::new(0),
            appended: Alone(AtomicU64::new(0)),
            following: AtomicBool::new(false),
            seen: AtomicU64::new(0),
        }
    }

    /// \[DESIGN\] The wall time of a commit as the database's clock reads
    /// `now`: the greater of `now` and the last commit's plus one
    /// microsecond, so the wall times of commits rise in the order they
    /// are taken, though the system's clock steps back. A restore to a
    /// time stops before the first commit after it (RULES.md D164), which
    /// a commit dated before the one ahead of it would defeat.
    pub(super) fn commit_wall(&self, now: i64) -> i64 {
        let after = |last: i64| now.max(last.saturating_add(1));
        let mut last = self.wall.0.load(Ordering::Relaxed);
        loop {
            match self.wall.0.compare_exchange_weak(last, after(last), Ordering::Relaxed, Ordering::Relaxed) {
                Ok(_) => return after(last),
                Err(seen) => last = seen,
            }
        }
    }

    /// Moves the last commit's wall time up to `wall`, one found in the
    /// log or a checkpoint, so a commit after a restart is dated after it
    /// though the clock stepped back (RULES.md D164).
    pub(super) fn wall_past(&self, wall: i64) {
        self.wall.0.fetch_max(wall, Ordering::Relaxed);
    }

    /// The wall time of the last commit, `i64::MIN` for none.
    pub(super) fn last_wall(&self) -> i64 {
        self.wall.0.load(Ordering::Relaxed)
    }

    fn stripe(&self, id: TxId) -> Option<&Stripe> {
        usize::try_from(id % STRIPES).ok().and_then(|i| self.stripes.get(i))
    }

    fn ended(&self, at: Timestamp) -> Option<&AtomicU64> {
        usize::try_from(at % RING).ok().and_then(|i| self.ended.get(i))
    }

    fn synced(&self, at: Timestamp) -> Option<&AtomicU64> {
        usize::try_from(at % RING).ok().and_then(|i| self.synced.get(i))
    }

    /// A new transaction's id and snapshot, counted open and active. The id
    /// is later than every one given before, on this thread's stripe
    /// (RULES.md D844).
    pub(super) fn begin(&self) -> (TxId, Timestamp) {
        let id = self.next_id.fetch_add(self.stride, Ordering::SeqCst).saturating_add(self.thread_stripe());
        let Some(stripe) = self.stripe(id) else { return (id, self.durable.load(Ordering::SeqCst)) };
        stripe.active.fetch_add(1, Ordering::SeqCst);
        let mut snapshots = lock_builtin(&stripe.snapshots);
        stripe.oldest.store(0, Ordering::SeqCst);
        let snapshot = self.durable.load(Ordering::SeqCst);
        let holders = snapshots.entry(snapshot).or_default();
        *holders = holders.saturating_add(1);
        stripe.oldest.store(snapshots.first_key_value().map_or(NONE, |(&s, _)| s), Ordering::SeqCst);
        (id, snapshot)
    }

    /// Transaction `id` is dropped and is active no more.
    pub(super) fn dropped(&self, id: TxId) {
        if let Some(stripe) = self.stripe(id) {
            stripe.active.fetch_sub(1, Ordering::SeqCst);
        }
    }

    /// How many transactions are active, begun and not yet dropped.
    pub(super) fn active(&self) -> usize {
        self.stripes.iter().map(|s| s.active.load(Ordering::SeqCst)).fold(0, usize::saturating_add)
    }

    /// Moves transaction `id` from snapshot `from` to the durable timestamp,
    /// which is counted open in its place and returned as its new snapshot.
    pub(super) fn moved(&self, id: TxId, from: Timestamp) -> Timestamp {
        let Some(stripe) = self.stripe(id) else { return self.durable.load(Ordering::SeqCst) };
        let mut snapshots = lock_builtin(&stripe.snapshots);
        stripe.oldest.store(0, Ordering::SeqCst);
        if let Some(holders) = snapshots.get_mut(&from) {
            *holders = holders.saturating_sub(1);
            if *holders == 0 {
                snapshots.remove(&from);
            }
        }
        let snapshot = self.durable.load(Ordering::SeqCst);
        let holders = snapshots.entry(snapshot).or_default();
        *holders = holders.saturating_add(1);
        stripe.oldest.store(snapshots.first_key_value().map_or(NONE, |(&s, _)| s), Ordering::SeqCst);
        snapshot
    }

    /// Transaction `id`, open at `snapshot`, counts it open once more, until
    /// as many `end`s of it. What it reads there is kept, though it moves
    /// on. Its count is already above 0, so the oldest is unchanged.
    pub(super) fn hold(&self, id: TxId, snapshot: Timestamp) {
        let Some(stripe) = self.stripe(id) else { return };
        let mut snapshots = lock_builtin(&stripe.snapshots);
        let holders = snapshots.entry(snapshot).or_default();
        *holders = holders.saturating_add(1);
        stripe.oldest.store(snapshots.first_key_value().map_or(NONE, |(&s, _)| s), Ordering::SeqCst);
    }

    /// Transaction `id`, at `snapshot`, has ended.
    pub(super) fn end(&self, id: TxId, snapshot: Timestamp) {
        let Some(stripe) = self.stripe(id) else { return };
        let mut snapshots = lock_builtin(&stripe.snapshots);
        if let Some(holders) = snapshots.get_mut(&snapshot) {
            *holders = holders.saturating_sub(1);
            if *holders == 0 {
                snapshots.remove(&snapshot);
            }
        }
        stripe.oldest.store(snapshots.first_key_value().map_or(NONE, |(&s, _)| s), Ordering::SeqCst);
    }

    /// A commit timestamp, later than every one given before. While it
    /// follows, it is the covered timestamp, as a commit there writes only
    /// temporary tables, which no other session reads (RULES.md D1503).
    pub(super) fn take_commit(&self) -> Timestamp {
        if self.following.load(Ordering::SeqCst) {
            return self.durable.load(Ordering::SeqCst);
        }
        let at = self.next_commit.fetch_add(1, Ordering::SeqCst);
        // Its slot in each ring is free once the commit `RING` before it is
        // durable. After a failed sync none is, and no change is taken.
        while at.saturating_sub(self.durable.load(Ordering::SeqCst)) >= RING && !self.halted.load(Ordering::SeqCst) {
            thread::yield_now();
        }
        at
    }

    /// The commit at `at` has ended, committed or not. The stable timestamp
    /// moves past it once every commit before it has ended too.
    pub(super) fn end_commit(&self, at: Timestamp) {
        if let Some(slot) = self.ended(at) {
            slot.store(at, Ordering::SeqCst);
        }
        loop {
            let stable = self.stable.load(Ordering::SeqCst);
            let next = stable.saturating_add(1);
            if self.ended(next).is_none_or(|slot| slot.load(Ordering::SeqCst) != next) {
                return;
            }
            // Another thread may have moved it already. Either way, look again.
            let _ = self.stable.compare_exchange(stable, next, Ordering::SeqCst, Ordering::SeqCst);
        }
    }

    /// The highest timestamp below which every commit has ended.
    pub(super) fn stable(&self) -> Timestamp {
        self.stable.load(Ordering::SeqCst)
    }

    /// The commits at `ats`, ended, are durable. Their commit records were
    /// synced, or they need none. Each is marked. Then the durable timestamp
    /// moves past those whose predecessors are all durable too, once for a
    /// group's sync. The waiters it reaches are woken, each alone (RULES.md
    /// D740).
    pub(super) fn end_syncs(&self, ats: impl Iterator<Item = Timestamp>) {
        for at in ats {
            if let Some(slot) = self.synced(at) {
                slot.store(at, Ordering::SeqCst);
            }
        }
        let mut moved = false;
        loop {
            let durable = self.durable.load(Ordering::SeqCst);
            let next = durable.saturating_add(1);
            if self.synced(next).is_none_or(|slot| slot.load(Ordering::SeqCst) != next) {
                break;
            }
            moved |= self.durable.compare_exchange(durable, next, Ordering::SeqCst, Ordering::SeqCst).is_ok();
        }
        if moved && self.waiting.load(Ordering::SeqCst) > 0 {
            self.wake_through(self.durable.load(Ordering::SeqCst));
        }
    }

    /// Wakes the threads waiting for a timestamp at or before `durable`.
    fn wake_through(&self, durable: Timestamp) {
        let reached = {
            let mut waits = lock_builtin(&self.waits);
            let later = waits.split_off(&durable.saturating_add(1));
            mem::replace(&mut *waits, later)
        };
        let threads: Vec<Thread> = reached.into_values().flatten().collect();
        self.waiting.fetch_sub(threads.len(), Ordering::SeqCst);
        for thread in threads {
            thread.unpark();
        }
    }

    /// The timestamp below which every commit is durable.
    pub(super) fn durable(&self) -> Timestamp {
        self.durable.load(Ordering::SeqCst)
    }

    /// Returns once the durable timestamp has reached `at`, true, or once a
    /// failed sync halted it first, false. The thread is counted under the
    /// lock a waker takes before it looks again. So a move of the durable
    /// timestamp between the look and the wait wakes it.
    pub(super) fn wait_durable(&self, at: Timestamp) -> bool {
        if self.durable.load(Ordering::SeqCst) >= at {
            return true;
        }
        if self.halted.load(Ordering::SeqCst) {
            return false;
        }
        {
            let mut waits = lock_builtin(&self.waits);
            self.waiting.fetch_add(1, Ordering::SeqCst);
            waits.entry(at).or_default().push(thread::current());
        }
        // Looked at after it is counted. A waker either sees it counted, or
        // moved the durable timestamp before this look.
        if self.durable.load(Ordering::SeqCst) >= at {
            self.wake_through(self.durable.load(Ordering::SeqCst));
        }
        loop {
            if self.durable.load(Ordering::SeqCst) >= at {
                return true;
            }
            if self.halted.load(Ordering::SeqCst) {
                return false;
            }
            thread::park_timeout(DURABLE_POLL);
        }
    }

    /// A sync of the log failed. The durable timestamp moves no more, and
    /// every wait for it ends.
    pub(super) fn halt(&self) {
        self.halted.store(true, Ordering::SeqCst);
        self.wake_through(Timestamp::MAX);
    }

    /// The oldest snapshot of an open transaction, or with none open, the
    /// durable timestamp. No transaction reads before it.
    ///
    /// A transaction beginning, or moving to a new snapshot, holds its
    /// stripe's oldest at 0 until its snapshot is taken. So no horizon read
    /// meanwhile passes it, and a horizon can be read below one read before
    /// it. A collection given such a horizon only collects less. A walk of
    /// versions outside any transaction raises it to its table's collected
    /// horizon (RULES.md D1322).
    ///
    /// \[DESIGN\] It is read twice, the first noted as given between, and
    /// the lesser is the answer (RULES.md D1505). A read at a snapshot
    /// given it counts its snapshot open, then looks at the highest noted.
    /// Either it sees one past its snapshot and does not begin, or the
    /// second read here sees its snapshot.
    pub(super) fn horizon(&self) -> Timestamp {
        let first = self.oldest_open();
        self.last_horizon.fetch_max(first, Ordering::SeqCst);
        first.min(self.oldest_open())
    }

    /// The durable timestamp, read first, or the oldest open snapshot.
    fn oldest_open(&self) -> Timestamp {
        let durable = self.durable.load(Ordering::SeqCst);
        self.stripes.iter().map(|s| s.oldest.load(Ordering::SeqCst)).fold(durable, u64::min)
    }

    /// Moves the ids past `id` and the commit timestamps past `at`, the
    /// highest of each found in an image or the log. Each counter moves past
    /// its own alone, so ids running ahead never push the timestamps past
    /// them (RULES.md D1644). No commit is under way, as in recovery, so
    /// every commit up to `at` counts as ended. While it follows, only its
    /// ids move, as its timestamps are the followed log's (RULES.md D1503).
    pub(super) fn advance_past(&self, (id, at): (TxId, Timestamp)) {
        self.next_id.fetch_max(stride_after(id.saturating_add(1), self.stride), Ordering::SeqCst);
        if self.following.load(Ordering::SeqCst) {
            return;
        }
        let next = at.saturating_add(1);
        let commit = self.next_commit.fetch_max(next, Ordering::SeqCst).max(next);
        self.stable.fetch_max(commit.saturating_sub(1), Ordering::SeqCst);
        self.durable.fetch_max(commit.saturating_sub(1), Ordering::SeqCst);
        // What recovery wrote names no older version (RULES.md D1505).
        self.last_horizon.fetch_max(commit.saturating_sub(1), Ordering::SeqCst);
    }

    /// The highest transaction id given so far, before its thread's stripe,
    /// or past which the ids were moved.
    pub(super) fn highest_id(&self) -> TxId {
        self.next_id.load(Ordering::SeqCst).saturating_sub(1)
    }

    /// The latest commit timestamp given, or a followed log named, 0 for
    /// none.
    pub(super) fn latest_commit(&self) -> Timestamp {
        self.next_commit.load(Ordering::SeqCst).saturating_sub(1).max(self.seen.load(Ordering::SeqCst))
    }

    /// This thread's stripe of the ids, its id's last bits.
    fn thread_stripe(&self) -> u64 {
        u64::try_from(thread_stripe(usize::try_from(self.stride).unwrap_or(usize::MAX))).unwrap_or_default()
    }

    /// The next transaction id, for tests.
    #[cfg(test)]
    pub(super) fn next_id(&self) -> TxId {
        self.next_id.load(Ordering::SeqCst)
    }
}

/// The first multiple of `stride` at or after `at`. The ids of a clock
/// whose ids begin at `at` begin there, each id its thread's stripe past a
/// multiple.
fn stride_after(at: u64, stride: u64) -> u64 {
    at.div_ceil(stride.max(1)).saturating_mul(stride.max(1))
}

// Unit tests of the stable and durable timestamps and the horizon (RULES.md
// R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;

    /// Ends commit `at`, durable as it ends.
    fn ended(clock: &Clock, at: Timestamp) {
        clock.end_commit(at);
        clock.end_syncs(std::iter::once(at));
    }

    /// Verifies: [DESIGN] RULES.md D29, D441, the clock. Commits ending out
    /// of order move the stable and durable timestamps only past those
    /// whose predecessors have all ended. Snapshots read the durable one.
    /// The horizon is the oldest open snapshot, or with none, the durable
    /// timestamp. A ring's worth of commits wraps around.
    #[test]
    fn the_stable_timestamp_waits_for_earlier_commits() {
        let clock = Clock::new(1);
        let (a, b) = (clock.take_commit(), clock.take_commit());
        assert_eq!((a, b, clock.stable()), (1, 2, 0));
        ended(&clock, b);
        assert_eq!(clock.stable(), 0, "1 has not ended");
        let (reader, snapshot) = clock.begin();
        assert_eq!(snapshot, 0);
        ended(&clock, a);
        assert_eq!((clock.stable(), clock.durable()), (2, 2), "both ended");
        assert_eq!(clock.horizon(), 0, "the reader is still open");
        clock.end(reader, snapshot);
        assert_eq!(clock.horizon(), 2);
        for _ in 0..RING * 2 {
            let at = clock.take_commit();
            ended(&clock, at);
        }
        assert_eq!(clock.durable(), 2 + RING * 2);
        clock.advance_past((10 * RING, 10 * RING));
        assert_eq!((clock.durable(), clock.take_commit()), (10 * RING, 10 * RING + 1));
        assert!(clock.next_id() > 10 * RING);
    }

    /// Verifies: [DESIGN] RULES.md D1644. Each counter moves past its own
    /// highest alone. Ids far ahead of the timestamps leave the next commit
    /// timestamp where its own highest puts it, and timestamps ahead of the
    /// ids leave the next id where its own puts it.
    #[test]
    fn ids_and_timestamps_move_past_their_own_highest_alone() {
        let clock = Clock::new(1);
        clock.advance_past((1_000_000, 5));
        assert_eq!(clock.take_commit(), 6, "not pushed past the ids");
        assert!(clock.next_id() > 1_000_000 && clock.highest_id() >= 1_000_000);
        let id = clock.next_id();
        clock.advance_past((0, 9_000_000));
        assert_eq!((clock.next_id(), clock.take_commit()), (id, 9_000_001), "the ids stay");
    }

    /// Verifies: [DESIGN] RULES.md D29, D844. Ids are given in the order
    /// transactions begin, whichever thread begins them. Each is on its
    /// thread's stripe, the same for every id of one thread, and none is 0.
    /// Moved past a highest id, the next is past it and still on its
    /// stripe. Each thread's transactions are counted active on its stripe,
    /// summed across them, until dropped.
    #[test]
    fn ids_go_on_in_order_each_on_its_threads_stripe() {
        let clock = std::sync::Arc::new(Clock::new(1));
        let mut ids = Vec::new();
        for _ in 0_u8..3 {
            let on = std::sync::Arc::clone(&clock);
            let (pair, stripe) = thread::spawn(move || ([on.begin().0, on.begin().0], on.thread_stripe())).join().unwrap();
            assert_eq!(pair[0] % clock.stride, stripe, "on its thread's stripe");
            ids.push(pair);
        }
        let flat: Vec<TxId> = ids.iter().flatten().copied().collect();
        assert!(flat.windows(2).all(|w| w[0] < w[1]) && flat[0] > 0, "in the order begun: {flat:?}");
        assert!(ids.iter().all(|[a, b]| a % clock.stride == b % clock.stride), "one stripe per thread: {ids:?}");
        assert_eq!(clock.active(), 6, "every thread's counted");
        for &id in &flat {
            clock.dropped(id);
        }
        assert_eq!(clock.active(), 0);
        let highest = clock.highest_id();
        clock.advance_past((highest.saturating_add(100), 0));
        let (next, _) = clock.begin();
        assert!(next > highest.saturating_add(100) && next % clock.stride == clock.begin().0 % clock.stride, "{next}");
    }

    /// Verifies: [DESIGN] RULES.md D441. A commit ended but not yet synced
    /// is stable and not durable, so a snapshot does not count it. A wait
    /// for the durable timestamp ends once every commit before it is
    /// synced, or with a failed sync, which halts it.
    #[test]
    fn a_snapshot_waits_for_the_sync() {
        let clock = std::sync::Arc::new(Clock::new(1));
        let (a, b) = (clock.take_commit(), clock.take_commit());
        clock.end_commit(a);
        ended(&clock, b);
        assert_eq!((clock.stable(), clock.durable(), clock.begin().1), (2, 0, 0));
        let first = std::sync::Arc::clone(&clock);
        let waiter = thread::spawn(move || first.wait_durable(b));
        thread::sleep(Duration::from_millis(20));
        assert!(!waiter.is_finished(), "1 is not synced");
        clock.end_syncs(std::iter::once(a));
        assert!(waiter.join().unwrap());
        assert_eq!(clock.begin().1, 2);
        let c = clock.take_commit();
        clock.end_commit(c);
        let second = std::sync::Arc::clone(&clock);
        let halted = thread::spawn(move || second.wait_durable(c));
        clock.halt();
        assert!(!halted.join().unwrap(), "halted");
        assert_eq!(clock.durable(), 2);
    }

    /// Verifies: [DESIGN] RULES.md D441, D740. A waiter for the durable
    /// timestamp is woken alone, once it reaches the waiter's own. Commits
    /// marked durable out of order wake no one until those before them are.
    /// One call marks several at once. A waiter for a later timestamp stays
    /// counted and asleep.
    #[test]
    fn a_waiter_is_woken_once_its_timestamp_is_durable() {
        let clock = std::sync::Arc::new(Clock::new(1));
        for _ in 0_u8..4 {
            let at = clock.take_commit();
            clock.end_commit(at);
        }
        let (early, late) = (std::sync::Arc::clone(&clock), std::sync::Arc::clone(&clock));
        let second = thread::spawn(move || early.wait_durable(2));
        let fourth = thread::spawn(move || late.wait_durable(4));
        while clock.waiting.load(Ordering::SeqCst) < 2 {
            thread::yield_now();
        }
        clock.end_syncs([2, 3].into_iter());
        assert_eq!((clock.durable(), clock.waiting.load(Ordering::SeqCst)), (0, 2), "1 is not durable");
        clock.end_syncs(std::iter::once(1));
        assert!(second.join().unwrap());
        assert_eq!((clock.durable(), clock.waiting.load(Ordering::SeqCst)), (3, 1), "4 waits on");
        assert!(!fourth.is_finished());
        clock.end_syncs(std::iter::once(4));
        assert!(fourth.join().unwrap());
        assert_eq!(clock.waiting.load(Ordering::SeqCst), 0);
    }
}
