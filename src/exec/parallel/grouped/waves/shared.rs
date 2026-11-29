//! \[DESIGN\] (RULES.md D1411) A wave's merge in two passes, so that the
//! texts of the groups it makes are not copied where the chunks they lie
//! in are mostly theirs. A Made holds the texts of all the partitions'
//! groups in its chunks, and a group new to its partition copied its
//! text into the partition's table; that copy was a third of a merge of
//! millions of distinct texts.
//!
//! In the first pass every partition merges the wave as before, but its
//! table's new groups' texts are left where they lie, the Made's chunk
//! shared, and how many octets of each chunk each table took is counted
//! into the wave's sums. Once every partition is merged the sums are
//! whole. In the second each partition keeps a chunk shared where the
//! tables that share it took at least half its room, and copies out the
//! texts of every other, then freezes or finishes as before. So the
//! chunks held past the wave are at most twice the texts they are held
//! for, and each table is charged twice the octets it took of each, all
//! of them together at least the chunk's room. A later Made's lookups in
//! the first pass compare with the texts an earlier one made where they
//! lie, as the copies would read alike.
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
use super::wide::{Merging, Widen, thawed_and_merged};
use super::{Frozen, PARTS};
use crate::error::Result;
use crate::exec::table::{GroupTable, Made};
use crate::exec::{Db, broken};
use crate::txn::TxId;

/// \[DESIGN\] (RULES.md D1411) Which chunks a wave's merge keeps shared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Sharing {
    /// Those the tables that share them take at least half the room of.
    Bound,
    /// Every one, whatever the tables take of it: a test's.
    #[cfg(test)]
    Every,
    /// None: the merge in one pass, every text copied, a test's.
    #[cfg(test)]
    Off,
}

/// A wave merged by its first pass: the chunks of its Mades, the octets
/// the partitions' tables took of each, and each partition's merge.
pub(super) struct Shared {
    /// The address of each chunk of the wave's Mades, in order.
    chunks: Vec<usize>,
    /// The octets the partitions' tables took of each of `chunks`.
    octets: Vec<AtomicUsize>,
    /// Each partition's merge, until the second pass takes it.
    merged: Vec<Mutex<Option<Merging>>>,
    /// Which chunks it keeps shared.
    sharing: Sharing,
}

impl Shared {
    /// The chunks of `wave`'s Mades, none taken yet.
    fn of(wave: &[Arc<Made>], sharing: Sharing) -> Shared {
        let mut chunks = Vec::new();
        wave.iter().for_each(|made| made.chunks(&mut |at| chunks.push(at)));
        chunks.sort_unstable();
        chunks.dedup();
        let octets = chunks.iter().map(|_| AtomicUsize::new(0)).collect();
        Shared { chunks, octets, merged: (0..PARTS).map(|_| Mutex::new(None)).collect(), sharing }
    }

    /// \[DESIGN\] (RULES.md D1411) The first pass of the merge of `wave`
    /// into the partitions `frozen` holds, on up to `degree` threads, led
    /// by `wide` partitions a thread (RULES.md D1282); none if its Mades
    /// hold no text, as there is nothing to share then and the merge is
    /// one pass as before, or if `sharing` says none is shared.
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
        #[cfg(test)]
        if sharing == Sharing::Off {
            return Ok(None);
        }
        let shared = Arc::new(Shared::of(wave, sharing));
        if shared.chunks.is_empty() {
            return Ok(None);
        }
        let (grouping, kept, wave, widen, into) =
            (Arc::clone(grouping), Arc::clone(frozen), Arc::clone(wave), widen.clone(), Arc::clone(&shared));
        let merge = Box::new(move |p: usize| {
            let merged = thawed_and_merged(&grouping, (&kept, p), (&wave, true), &widen)?;
            into.count(&merged);
            let slot = into.merged.get(p).ok_or_else(|| broken("a partition past the last"))?;
            *slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(merged);
            Ok(())
        });
        Morsels::led(db, tx, (PARTS, degree), merge, Some(Lead::unmetered(wide))).try_for_each(|done| done)?;
        Ok(Some(shared))
    }

    /// Adds to the wave's sums the octets `merged`'s tables took of each
    /// of its chunks.
    fn count(&self, merged: &Merging) {
        let mut taken = |at: usize, _: usize, octets: usize| {
            if let Some(sum) = self.chunks.binary_search(&at).ok().and_then(|n| self.octets.get(n)) {
                sum.fetch_add(octets, Ordering::Relaxed);
            }
        };
        match merged {
            Merging::Table(table) => table.chunk_octets(&mut taken),
            Merging::Wide(wide) => wide.tables().for_each(|table| table.chunk_octets(&mut taken)),
        }
    }

    /// \[DESIGN\] (RULES.md D1411) Whether the chunk at `at`, of `room`
    /// bytes, is kept shared: one of no Made of the wave, shared by an
    /// earlier wave, is; one of the wave is where the tables took at
    /// least half its room, so what they hold of it is at most twice
    /// the texts they hold there.
    fn keeps(&self, at: usize, room: usize) -> bool {
        let Ok(n) = self.chunks.binary_search(&at) else { return true };
        match self.sharing {
            Sharing::Bound => self.octets.get(n).is_some_and(|sum| sum.load(Ordering::Relaxed).saturating_mul(2) >= room),
            #[cfg(test)]
            Sharing::Every => true,
            #[cfg(test)]
            Sharing::Off => false,
        }
    }

    /// The second pass's partition `p`: its merge, taken, each chunk it
    /// shares kept or copied out (`keeps`).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the partition was not merged by the first pass.
    pub(super) fn taken(&self, p: usize) -> Result<Merging> {
        let slot = self.merged.get(p).and_then(|slot| slot.lock().unwrap_or_else(PoisonError::into_inner).take());
        let mut merged = slot.ok_or_else(|| broken("a partition the first pass did not merge"))?;
        let keep = |at: usize, room: usize| self.keeps(at, room);
        match &mut merged {
            Merging::Table(table) => table.settle(&keep),
            Merging::Wide(wide) => wide.tables_mut().for_each(|table: &mut GroupTable| table.settle(&keep)),
        }
        Ok(merged)
    }
}

/// Partition `p`'s merge of `wave`: the first pass's, settled, if
/// `shared` holds it, else merged in one pass with every text copied.
///
/// # Errors
///
/// As merging the partition fails.
pub(super) fn merged_part(
    shared: Option<&Shared>,
    grouping: &Grouping,
    (frozen, p): (&Frozen, usize),
    wave: &[Arc<Made>],
    widen: &Widen,
) -> Result<Merging> {
    match shared {
        Some(shared) => shared.taken(p),
        None => thawed_and_merged(grouping, (frozen, p), (wave, false), widen),
    }
}

// Unit tests: a wave merged with its texts shared, or copied, gives the
// same groups (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
