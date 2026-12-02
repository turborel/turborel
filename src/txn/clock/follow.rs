//! \[DESIGN\] The clock of a database that follows a log another replica
//! writes, and reads at a snapshot given (RULES.md D1501, D1503, D1505).
//!
//! A following database reads at the primary's timestamps. Its replay
//! stamps each version it writes with the timestamp the primary committed
//! it at. Its stable and durable timestamps are the covered timestamp, the
//! one below which every commit of the log is applied (`followed/covered.rs`),
//! and they move only to it (`follow_to`). It gives no commit timestamp of
//! its own. A commit there writes only temporary tables, and takes the
//! covered timestamp. Its ids go on as ever. Promoted, it moves its
//! counters past every id and timestamp it was given (`unfollow`).
//!
//! A primary notes the highest commit timestamp whose commit record it
//! appended. A commit that took a timestamp and wrote no commit record
//! looks, once its timestamp has ended, at the stable timestamp and then at
//! that highest. Unless every timestamp up to its own has ended and no
//! later record was appended, it writes an abort record naming its
//! timestamp (`uncovered`). So a following database never waits on a
//! timestamp no record names.
//!
//! A read at a snapshot given counts it open in its stripe, as a beginning
//! transaction counts its own, and begins only if no horizon given was past
//! it (`begin_at`, `Clock::horizon`).

use std::sync::atomic::Ordering;

use super::{Clock, ID_STRIDE, ID_STRIPES, NONE, Timestamp, TxId};
use crate::sync::{lock_builtin, thread_stripe};

impl Clock {
    /// It follows a log from now, its stable and durable timestamps the
    /// covered timestamp `covered`. It is opened, or was given no log's
    /// records yet, so no transaction reads past `covered` meanwhile, and
    /// they are set to it. A read at a snapshot given before it begins no
    /// more, as the versions an image holds name no older ones kept
    /// (`begin_at`).
    pub(in crate::txn) fn follow_from(&self, covered: Timestamp) {
        self.following.store(true, Ordering::SeqCst);
        self.seen.fetch_max(covered, Ordering::SeqCst);
        self.stable.store(covered, Ordering::SeqCst);
        self.durable.store(covered, Ordering::SeqCst);
        self.last_horizon.store(covered, Ordering::SeqCst);
    }

    /// The covered timestamp moved to `covered`. The stable and durable
    /// timestamps move up to it, never past, and never back.
    pub(in crate::txn) fn follow_to(&self, covered: Timestamp) {
        self.stable.fetch_max(covered, Ordering::SeqCst);
        let before = self.durable.fetch_max(covered, Ordering::SeqCst);
        if covered > before && self.waiting.load(Ordering::SeqCst) > 0 {
            self.wake_through(covered);
        }
    }

    /// A followed log named the commit timestamp `at`.
    pub(in crate::txn) fn seen(&self, at: Timestamp) {
        self.seen.fetch_max(at, Ordering::SeqCst);
    }

    /// \[DESIGN\] The highest commit timestamp a version it holds may carry
    /// (RULES.md D1607). Following, it is the highest a followed log named,
    /// as its counters moved past its own transaction ids too. Else it is
    /// its latest commit.
    pub(in crate::txn) fn stamped(&self) -> Timestamp {
        if self.follows() { self.seen.load(Ordering::SeqCst) } else { self.latest_commit() }
    }

    /// Whether it follows a log.
    pub(in crate::txn) fn follows(&self) -> bool {
        self.following.load(Ordering::SeqCst)
    }

    /// It follows no more, promoted. Its counters move past every id and
    /// timestamp it gave or was given, so each it gives from now is later.
    pub(in crate::txn) fn unfollow(&self) {
        self.following.store(false, Ordering::SeqCst);
        self.advance_past((self.highest_id(), self.latest_commit()));
    }

    /// The commit record of the commit at `at` is to be appended. This is
    /// noted before its floor is read (RULES.md D1501).
    pub(in crate::txn) fn appending(&self, at: Timestamp) {
        self.appended.fetch_max(at, Ordering::SeqCst);
    }

    /// Whether the commit at `at`, ended with no commit record, is to write
    /// an abort record naming it. It is not if every commit up to it has
    /// ended, read first, and no later commit record was appended, read
    /// after. A commit record noted later reads its floor later still, and
    /// that floor is at or past `at`.
    pub(in crate::txn) fn uncovered(&self, at: Timestamp) -> bool {
        let ended = self.stable.load(Ordering::SeqCst) >= at;
        !(ended && self.appended.load(Ordering::SeqCst) <= at)
    }

    /// \[DESIGN\] A new transaction's id, reading at `snapshot`, counted
    /// open and active as `begin` counts one (RULES.md D1505). It is none,
    /// and nothing is counted, if a horizon given was past `snapshot`, as
    /// what it would read there may be collected or frozen.
    pub(in crate::txn) fn begin_at(&self, snapshot: Timestamp) -> Option<TxId> {
        let id = self
            .next_id
            .fetch_add(ID_STRIDE, Ordering::SeqCst)
            .saturating_add(u64::try_from(thread_stripe(ID_STRIPES)).unwrap_or_default());
        let stripe = self.stripe(id)?;
        stripe.active.fetch_add(1, Ordering::SeqCst);
        {
            let mut snapshots = lock_builtin(&stripe.snapshots);
            let holders = snapshots.entry(snapshot).or_default();
            *holders = holders.saturating_add(1);
            stripe.oldest.store(snapshots.first_key_value().map_or(NONE, |(&s, _)| s), Ordering::SeqCst);
        }
        if self.last_horizon.load(Ordering::SeqCst) > snapshot {
            self.end(id, snapshot);
            self.dropped(id);
            return None;
        }
        Some(id)
    }
}

// Unit tests of the clock of a following database and of reads at a
// snapshot given (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::thread;

    use super::*;

    /// Ends commit `at`, durable as it ends.
    fn ended(clock: &Clock, at: Timestamp) {
        clock.end_commit(at);
        clock.end_syncs(std::iter::once(at));
    }

    /// Verifies: [DESIGN] RULES.md D1503. A following clock's stable and
    /// durable timestamps are the covered one, set as it begins to follow
    /// and moved only up. Moved past the ids and timestamps a log names, its
    /// ids move and its timestamps do not. A commit takes the covered
    /// timestamp, and moves nothing. Promoted, its next timestamp is past
    /// every one it was given.
    #[test]
    fn a_following_clock_reads_at_the_covered_timestamp() {
        let clock = Clock::new(1);
        clock.advance_past((500, 500));
        clock.follow_from(20);
        assert_eq!((clock.stable(), clock.durable(), clock.begin().1, clock.follows()), (20, 20, 20, true));
        clock.advance_past((9000, 9000));
        assert_eq!(clock.durable(), 20, "only its ids moved");
        assert!(clock.next_id() > 9000);
        clock.follow_to(25);
        clock.follow_to(22);
        assert_eq!((clock.stable(), clock.durable()), (25, 25), "never back");
        let at = clock.take_commit();
        ended(&clock, at);
        assert_eq!((at, clock.durable()), (25, 25), "a commit there moves nothing");
        clock.seen(10_000);
        assert_eq!(clock.latest_commit(), 10_000);
        clock.unfollow();
        let next = clock.take_commit();
        assert!(next > 10_000 && !clock.follows(), "{next}");
    }

    /// Verifies: [DESIGN] RULES.md D1501. A commit with no record writes an
    /// abort record unless every commit up to it has ended and no later
    /// commit record was appended. MC/DC pairs are (ended, none later)
    /// against (not ended, none later) and (ended, one later).
    #[test]
    fn a_commit_with_no_record_is_covered_when_none_races_it() {
        let clock = Clock::new(1);
        let (a, b) = (clock.take_commit(), clock.take_commit());
        ended(&clock, b);
        assert!(clock.uncovered(b), "a has not ended");
        ended(&clock, a);
        assert!(!clock.uncovered(b), "every one ended and none later");
        let c = clock.take_commit();
        let d = clock.take_commit();
        clock.appending(d);
        ended(&clock, c);
        assert!(clock.uncovered(c), "d's record was appended");
    }

    /// Verifies: [DESIGN] RULES.md D1505. A read at a snapshot given begins
    /// when no horizon given was past it, and holds the horizon at it until
    /// it ends. Once a horizon past it was given, it does not begin, and
    /// counts nothing.
    #[test]
    fn a_read_at_a_snapshot_given_holds_the_horizon() {
        let clock = Clock::new(1);
        for _ in 0_u8..5 {
            let at = clock.take_commit();
            ended(&clock, at);
        }
        let id = clock.begin_at(3).expect("no horizon was given");
        assert_eq!((clock.horizon(), clock.active()), (3, 1));
        clock.end(id, 3);
        clock.dropped(id);
        assert_eq!(clock.horizon(), 5);
        assert_eq!(clock.begin_at(4), None, "a horizon of 5 was given");
        assert_eq!((clock.active(), clock.horizon()), (0, 5), "nothing counted");
        assert!(clock.begin_at(5).is_some());
    }

    /// Verifies: [DESIGN] RULES.md D1505. Reads at a snapshot given racing
    /// horizons read meanwhile never see a horizon past their snapshot once
    /// they have begun.
    #[test]
    fn no_horizon_passes_a_read_begun_at_a_snapshot_given() {
        let clock = Arc::new(Clock::new(1));
        for _ in 0_u8..50 {
            let at = clock.take_commit();
            ended(&clock, at);
        }
        let reader = Arc::clone(&clock);
        let readers = thread::spawn(move || {
            let mut begun = Vec::new();
            for snapshot in 1..=50 {
                if let Some(id) = reader.begin_at(snapshot) {
                    begun.push((id, snapshot, reader.horizon()));
                }
            }
            begun
        });
        let mut highest = 0;
        for _ in 0_u16..500 {
            highest = highest.max(clock.horizon());
        }
        for (id, snapshot, seen) in readers.join().unwrap() {
            assert!(seen <= snapshot, "{seen} past {snapshot}");
            clock.end(id, snapshot);
        }
        assert!(highest <= 50);
    }
}
