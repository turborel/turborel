//! \[DESIGN\] (RULES.md D1411) A wave's merge with the texts of the groups
//! it makes not copied where the chunks they lie in are mostly theirs.
//! A Made holds the texts of all the partitions' groups in its chunks.
//! A group new to its partition would copy its text into the
//! partition's table, and of many distinct texts that copy is a large
//! part of the merge.
//!
//! A wave before the last is merged in two passes. In the first every
//! partition merges the wave, but its table's new groups' texts are left
//! where they lie, the Made's chunk shared, and its groups frozen. How
//! many octets of each chunk each partition took is counted into the
//! wave's sums. Once every partition is merged the sums
//! are whole. In the second each partition keeps a chunk shared where
//! the partitions that share it took at least half its room, and copies
//! out the texts of every other, then is held or written to the spill. So
//! the chunks held past the wave are at most twice the texts they are
//! held for. Each partition is charged a kept chunk's room in the share
//! its texts are of those all took, all of them together the chunk's
//! room. A later Made's lookups in the first pass compare with the texts
//! an earlier one made where they lie, as the copies would read alike.
//!
//! The last wave is merged in one pass with every text shared, as each
//! partition is finished in the same step and its groups given as rows
//! or columns of their own, which copy each text once more. No shared
//! chunk is held past the wave there.
//!
//! A chunk is shared as Pai, Druschel and Zwaenepoel, "IO-Lite" (OSDI
//! 1999), share immutable buffers among those that read them, by
//! reference count and not by copy. Which chunks are copied out is the
//! cleaning of a log-structured file system, Rosenblum and Ousterhout
//! (SOSP 1991, section 3.4), which copies the live data out of a segment
//! mostly dead and leaves a segment mostly live where it is.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use super::super::super::run::{Lead, Morsels};
use super::super::Grouping;
use super::wide::{Kept, Widen, thawed_and_merged};
use super::{Frozen, PARTS};
use crate::error::Result;
use crate::exec::table::Made;
use crate::exec::{Db, broken};
use crate::txn::TxId;

/// \[DESIGN\] (RULES.md D1411) Which chunks a wave's merge keeps shared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::exec::parallel::grouped) enum Sharing {
    /// Those the partitions that share them take at least half the room
    /// of.
    Bound,
    /// Every one, whatever the partitions take of it, as a test asks.
    #[cfg(test)]
    Every,
    /// None, the merge in one pass and every text copied, as a test asks.
    #[cfg(test)]
    Off,
}

impl Sharing {
    /// Whether a merge shares the chunks its texts lie in.
    pub(super) fn shares(self) -> bool {
        match self {
            Sharing::Bound => true,
            #[cfg(test)]
            Sharing::Every => true,
            #[cfg(test)]
            Sharing::Off => false,
        }
    }
}

/// A wave merged by its first pass. It holds the chunks of its Mades, the
/// octets the partitions took of each, and each partition's groups frozen.
pub(super) struct Shared {
    /// The address of each chunk of the wave's Mades, in order.
    chunks: Vec<usize>,
    /// The octets the partitions took of each of `chunks`.
    octets: Vec<AtomicUsize>,
    /// Each partition's groups, until the second pass takes them.
    merged: Vec<Mutex<Option<Kept>>>,
    /// Which chunks it keeps shared.
    sharing: Sharing,
}

impl Shared {
    /// The chunks of `wave`'s Mades, none taken yet.
    fn of(wave: &[Arc<Made>], sharing: Sharing) -> Shared {
        let mut chunks = Vec::new();
        for made in wave {
            made.chunks(&mut |at| chunks.push(at));
        }
        chunks.sort_unstable();
        chunks.dedup();
        let octets = chunks.iter().map(|_| AtomicUsize::new(0)).collect();
        Shared { chunks, octets, merged: (0..PARTS).map(|_| Mutex::new(None)).collect(), sharing }
    }

    /// \[DESIGN\] (RULES.md D1411) The first pass of the merge of `wave`
    /// into the partitions `frozen` holds, on up to `degree` threads, led
    /// by `wide` partitions a thread (RULES.md D1282). It is none if its
    /// Mades hold no text, as there is nothing to share then and the merge
    /// is one pass, or if `sharing` says none is shared.
    ///
    /// # Errors
    ///
    /// As merging a partition fails.
    pub(super) fn merged(
        (grouping, frozen): (&Arc<Grouping>, &Frozen),
        wave: &Arc<Vec<Arc<Made>>>,
        (db, tx, degree): (&Db, TxId, usize),
        (wide, widen, sharing): (usize, &Widen, Sharing),
    ) -> Result<Option<Arc<Shared>>> {
        let shared = Arc::new(Shared::of(wave, sharing));
        if shared.chunks.is_empty() || !sharing.shares() {
            return Ok(None);
        }
        let (grouping, kept, wave, widen, into) =
            (Arc::clone(grouping), Arc::clone(frozen), Arc::clone(wave), widen.clone(), Arc::clone(&shared));
        let merge = Box::new(move |p: usize| {
            let merged = thawed_and_merged(&grouping, (&kept, p), (&wave, true), &widen)?.frozen()?;
            into.count(&merged);
            let slot = into.merged.get(p).ok_or_else(|| broken("a partition past the last"))?;
            *slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(merged);
            Ok(())
        });
        Morsels::led(db, tx, (PARTS, degree), merge, Some(Lead::unmetered(wide))).try_for_each(|done| done)?;
        Ok(Some(shared))
    }

    /// Adds to the wave's sums the octets `merged` took of each of its
    /// chunks.
    fn count(&self, merged: &Kept) {
        let mut taken = |at: usize, _: usize, octets: usize| {
            if let Some(sum) = self.chunks.binary_search(&at).ok().and_then(|n| self.octets.get(n)) {
                sum.fetch_add(octets, Ordering::Relaxed);
            }
        };
        match merged {
            Kept::Table(made) => made.chunk_octets(&mut taken),
            Kept::Wide(adopted) => adopted.mades().for_each(|made| made.chunk_octets(&mut taken)),
        }
    }

    /// \[DESIGN\] (RULES.md D1411) Whether the chunk at `at`, of `room`
    /// bytes, is kept shared, and the octets the partitions took of it if
    /// so. One of no Made of the wave, a chunk made by the partition or
    /// shared by an earlier wave, is kept as it is, no octets told. One of
    /// the wave is kept where the partitions took at least half its room,
    /// so what they hold of it is at most twice the texts they hold
    /// there. It is none if they took less, and the chunk is copied out.
    fn judged(&self, at: usize, room: usize) -> Option<usize> {
        let Ok(n) = self.chunks.binary_search(&at) else { return Some(0) };
        let all = self.octets.get(n).map_or(0, |sum| sum.load(Ordering::Relaxed));
        match self.sharing {
            Sharing::Bound => (all.saturating_mul(2) >= room).then_some(all),
            #[cfg(test)]
            Sharing::Every => Some(all),
            #[cfg(test)]
            Sharing::Off => None,
        }
    }

    /// The groups of partition `p` the second pass takes, each chunk they
    /// share kept or copied out (`judged`).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the partition was not merged by the first pass.
    pub(super) fn taken(&self, p: usize) -> Result<Kept> {
        let slot = self.merged.get(p).and_then(|slot| slot.lock().unwrap_or_else(PoisonError::into_inner).take());
        let mut merged = slot.ok_or_else(|| broken("a partition the first pass did not merge"))?;
        let judge = |at: usize, room: usize| self.judged(at, room);
        match &mut merged {
            Kept::Table(made) => made.settle(&judge),
            Kept::Wide(adopted) => adopted.mades_mut().for_each(|made| made.settle(&judge)),
        }
        Ok(merged)
    }
}

/// Partition `p`'s groups after `wave`, frozen. They are the first
/// pass's, settled, if `shared` holds them, else merged in one pass with
/// every text copied.
///
/// # Errors
///
/// As merging the partition fails.
pub(super) fn kept_part(
    shared: Option<&Shared>,
    grouping: &Grouping,
    (frozen, p): (&Frozen, usize),
    wave: &[Arc<Made>],
    widen: &Widen,
) -> Result<Kept> {
    match shared {
        Some(shared) => shared.taken(p),
        None => thawed_and_merged(grouping, (frozen, p), (wave, false), widen)?.frozen(),
    }
}

// Unit tests that a wave merged with its texts shared, or copied, gives
// the same groups (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
