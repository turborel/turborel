//! \[EXTENSION\] What a plan's node counts of its rows done as it runs, for
//! its statement's progress (RULES.md D2641). A scan, an index scan, an
//! index join and a sort each hold one. A plan made holds none, and the
//! statement about to run it gives each of those nodes one of its own
//! (`exec/progress.rs`). So a plan kept for a prepared statement, cloned
//! for each execution, counts each apart.
//!
//! The rows are counted by the threads doing the work, on a `Summed` of
//! as many stripes as threads run the node, and only at the end of a
//! batch (`txn::counted`), never a row at a time. Each count is held in
//! its statement's one list of them (`Watched`), so a node given one
//! allocates nothing of its own.

use std::fmt;
use std::sync::{Arc, OnceLock};

use crate::exec::progress::{Members, Watched};
use crate::sync::Summed;

/// \[EXTENSION\] What runs at the end of each batch a node counts, under the
/// feature `test-hooks` alone, so a test holds a scan between two batches.
#[cfg(feature = "test-hooks")]
pub type Pace = Arc<dyn Fn() + Send + Sync>;

/// \[EXTENSION\] The count of a node's rows done, as the module says.
pub(crate) struct Watching {
    /// The rows done.
    rows: Summed,
    /// The rows members of a replica group told they did of it, of a part
    /// spread to them (RULES.md D2645).
    members: Members,
    /// What runs at the end of each batch, if anything.
    #[cfg(feature = "test-hooks")]
    pace: Option<Pace>,
}

impl Watching {
    /// A count of rows that `stripes` threads may add to at once.
    pub(crate) fn new(stripes: usize) -> Watching {
        Watching {
            rows: Summed::new(stripes),
            members: Members::default(),
            #[cfg(feature = "test-hooks")]
            pace: None,
        }
    }

    /// The count, which runs `pace` at the end of each batch and as a
    /// member tells its rows.
    #[cfg(feature = "test-hooks")]
    pub(crate) fn paced(self, pace: Option<Pace>) -> Watching {
        Watching { pace, ..self }
    }

    /// `rows` more rows done, at the end of a batch.
    pub(crate) fn add(&self, rows: u64) {
        self.rows.add(rows);
        #[cfg(feature = "test-hooks")]
        self.paced_now();
    }

    /// Runs its pace, if it has one. It is built under `test-hooks` alone,
    /// as only a test sets a pace.
    #[cfg(feature = "test-hooks")]
    fn paced_now(&self) {
        if let Some(pace) = &self.pace {
            pace();
        }
    }

    /// The rows done now.
    pub(crate) fn rows(&self) -> u64 {
        self.rows.sum()
    }

    /// Notes that `member` told it has done `rows` rows so far, none if it
    /// told no count.
    pub(crate) fn member_counted(&self, member: u64, rows: Option<u64>) {
        self.members.noted(member, rows);
        #[cfg(feature = "test-hooks")]
        self.paced_now();
    }

    /// What each member told it did, by member, in the order first told.
    #[cfg(test)]
    pub(crate) fn members(&self) -> Vec<(u64, Option<u64>)> {
        self.members.read()
    }

    /// Notes that the feed of `member` has taken in `bytes` bytes, the last
    /// `micros` microseconds after it began (RULES.md D3575).
    pub(crate) fn member_moved(&self, member: u64, moved: (u64, u64)) {
        self.members.moved(member, moved);
    }

    /// What each member told and moved, in the order first told.
    pub(crate) fn told(&self) -> Vec<crate::exec::progress::Told> {
        self.members.told()
    }
}

/// \[EXTENSION\] A node's count of its rows done, the one at its place in
/// its statement's list of them. A clone is the same count.
#[derive(Clone)]
pub(crate) struct Count {
    /// The statement's counts.
    of: Arc<Watched>,
    /// The place of this one among them.
    at: usize,
}

impl Count {
    /// The count at place `at` of `of`.
    pub(crate) fn new(of: Arc<Watched>, at: usize) -> Count {
        Count { of, at }
    }

    /// A count of a node of no statement's list, that `stripes` threads may
    /// add to at once, as a member counts the rows it reads of a part.
    pub(crate) fn alone(stripes: usize) -> Count {
        Count { of: Arc::new(Watched::alone(stripes)), at: 0 }
    }

    /// The count itself.
    fn watching(&self) -> Option<&Watching> {
        self.of.watching(self.at)
    }

    /// `rows` more rows done, at the end of a batch.
    pub(crate) fn add(&self, rows: u64) {
        if let Some(watching) = self.watching() {
            watching.add(rows);
        }
    }

    /// The rows done now.
    pub(crate) fn rows(&self) -> u64 {
        self.watching().map_or(0, Watching::rows)
    }

    /// Notes that `member` told it has done `rows` rows so far, none if it
    /// told no count.
    pub(crate) fn member_counted(&self, member: u64, rows: Option<u64>) {
        if let Some(watching) = self.watching() {
            watching.member_counted(member, rows);
        }
    }

    /// Notes that the feed of `member` has taken in `bytes` bytes, the last
    /// `micros` microseconds after it began (RULES.md D3575).
    pub(crate) fn member_moved(&self, member: u64, moved: (u64, u64)) {
        if let Some(watching) = self.watching() {
            watching.member_moved(member, moved);
        }
    }

    /// What each member told it did, by member, in the order first told.
    #[cfg(test)]
    pub(crate) fn members(&self) -> Vec<(u64, Option<u64>)> {
        self.watching().map(Watching::members).unwrap_or_default()
    }
}

/// \[EXTENSION\] A node's count of its rows done, once its statement gives
/// it one. It is given once, as the plan is about to run, through a shared
/// reference, by a walk in the order that numbers the plan's nodes
/// (`fingerprint.rs`). A clone holds the same count, as a part run in
/// parallel clones its plan for each thread and each counts as the node.
#[derive(Clone, Default)]
pub struct Watch(OnceLock<Count>);

impl Watch {
    /// Gives it the count `count`, unless it has one.
    pub(crate) fn give(&self, count: Count) {
        // A plan is given its counts once, right before it runs and is
        // consumed, so one it has already is its statement's.
        let _ = self.0.set(count);
    }

    /// Its count, if it has one.
    pub(crate) fn counted(&self) -> Option<&Count> {
        self.0.get()
    }
}

/// \[EXTENSION\] The rows done between two tellings of a node's progress
/// (RULES.md D2642). It is derived, not tuned. A node done by batch tells
/// once a batch, since a batch is the least it hands on, so its tellings
/// are fixed at one shared add for each `BATCH_ROWS` rows. A node done a
/// row at a time is held to the same, so the two cost alike and show
/// alike. A smaller count would add shared adds to the row path alone,
/// and a larger one would leave the row path's count further behind the
/// batch path's for no saving the batch path could share. A test holds
/// the two equal.
pub(crate) const TOLD_EVERY: u64 = 2_048;

/// \[EXTENSION\] What one thread has done of a node and not yet told its
/// count (RULES.md D2642). It tells once `TOLD_EVERY` rows gather and as
/// it is dropped, so a row done costs a compare, and a batch one relaxed
/// add on the thread's stripe.
pub(crate) struct Telling {
    /// The node's count, if it counts.
    watch: Option<Count>,
    /// The rows done and not yet told.
    pending: u64,
}

impl Telling {
    /// What a thread tells `watch`'s count.
    pub(crate) fn of(watch: &Watch) -> Telling {
        Telling { watch: watch.counted().cloned(), pending: 0 }
    }

    /// What a thread tells `watch`, if any.
    pub(crate) fn to(watch: Option<Count>) -> Telling {
        Telling { watch, pending: 0 }
    }

    /// `rows` more done, told if a batch has gathered.
    #[inline]
    pub(crate) fn add(&mut self, rows: u64) {
        if self.watch.is_some() {
            self.pending = self.pending.saturating_add(rows);
            if self.pending >= TOLD_EVERY {
                self.tell();
            }
        }
    }

    /// A batch of `rows` more done, told at once with what gathered.
    pub(crate) fn batch(&mut self, rows: u64) {
        if self.watch.is_some() {
            self.pending = self.pending.saturating_add(rows);
            self.tell();
        }
    }

    /// Tells what gathered.
    pub(crate) fn tell(&mut self) {
        if let Some(watch) = self.watch.as_ref().filter(|_| self.pending > 0) {
            watch.add(std::mem::take(&mut self.pending));
        }
    }
}

impl Drop for Telling {
    fn drop(&mut self) {
        self.tell();
    }
}

impl fmt::Debug for Watch {
    /// A plan's text names no count, so two plans that differ only in
    /// theirs print alike.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Watch")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bytes a plan took before its counting nodes held their watches,
    /// as measured of the plan of that build. Planning moves plans by
    /// value at every step, so a larger one costs each query planned.
    const PLAN_BYTES: usize = 352;

    /// Verifies: [EXTENSION] RULES.md D2641. A plan whose scans, index
    /// scans, index joins and sorts each hold a watch is no larger than a
    /// plan was before they held one, so a short query planned anew moves
    /// no more bytes for its progress.
    #[test]
    fn a_plan_is_no_larger_for_its_watches() {
        let bytes = size_of::<crate::physical::Plan>();
        assert!(bytes <= PLAN_BYTES, "a plan takes {bytes} bytes");
    }

    /// Verifies: [EXTENSION] RULES.md D2642. A node's progress done a row at
    /// a time is told at the executor's batch, what gathered below it told
    /// as its teller is dropped, a batch done whole is told at once, and a
    /// teller of no count tells nothing.
    #[test]
    fn progress_is_told_by_batch() {
        assert_eq!(usize::try_from(TOLD_EVERY), Ok(crate::storage::BATCH_ROWS));
        let watching = Count::alone(1);
        let mut telling = Telling::to(Some(watching.clone()));
        telling.add(TOLD_EVERY - 1);
        assert_eq!(watching.rows(), 0, "below a batch");
        telling.add(2);
        assert_eq!(watching.rows(), TOLD_EVERY + 1, "a batch gathered");
        telling.add(5);
        drop(telling);
        assert_eq!(watching.rows(), TOLD_EVERY + 6, "the rest as it is dropped");
        let mut batched = Telling::to(Some(watching.clone()));
        batched.batch(10);
        assert_eq!(watching.rows(), TOLD_EVERY + 16, "a batch told at once");
        Telling::of(&Watch::default()).add(TOLD_EVERY);
    }
}
