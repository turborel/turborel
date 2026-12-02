//! \[DESIGN\] (RULES.md D1572) A hash index's entries cut into parts read
//! apart (RULES.md D297), by the order of their keys' hashes with the bits
//! reversed, then their rows. A hash is of its key's bytes alone, encoded
//! as every platform encodes them (`engine/key.rs`), and a row id is
//! logged, so that order is the same on every member of a replica group.
//! Every bucket of a linear hash table, whatever its level and split
//! pointer, is one run of that order (`engine/hash/cut.rs`), so a member
//! cuts its own copy where the asking node cut its own, and each part is
//! the same entries there (RULES.md D1508).
//!
//! A cut is the reversed hash u64 and the row u64, big-endian. Part n
//! holds the entries above cut n - 1 up to cut n, including it. A probe of
//! every entry is cut at the ends of runs of buckets, each cut's row the
//! greatest, so each part reads whole buckets of the table that cut it.
//! The entries of one key share its hash, so a probe of a key is cut at
//! rows of its entries, each part reading the key's chain and keeping its
//! own rows.

use std::sync::Arc;

use super::{HashIndex, Lookup, answering, row_of};
use crate::engine::hash::{Reversed, reversed_of};
use crate::error::Result;
use crate::index::{Entries, Key, Probe};
use crate::storage::RowId;

/// A place in the order parts are cut in, a reversed hash and a row.
type Place = (u64, RowId);

/// Bytes of a cut's reversed hash, and of its row.
const HALF_BYTES: usize = 8;
/// Bytes of a cut, its reversed hash and its row.
const CUT_BYTES: usize = 16;
/// \[DESIGN\] The rows of a key sampled for each part its probe is cut
/// into. Eight a part keep a part within an eighth of its share whatever
/// the rows' ids, and cost a few words a part.
const SAMPLED_PER_PART: usize = 8;

/// The bytes of the cut at `place`.
fn cut_of((hash, row): Place) -> Vec<u8> {
    [hash.to_be_bytes(), row.to_be_bytes()].concat()
}

/// The place a cut's bytes name, none if they are not a cut's.
fn place_of(cut: &[u8]) -> Option<Place> {
    let bytes: [u8; CUT_BYTES] = cut.try_into().ok()?;
    let (hash, row) = bytes.split_at(HALF_BYTES);
    Some((u64::from_be_bytes(hash.try_into().ok()?), RowId::from_be_bytes(row.try_into().ok()?)))
}

/// The bounds of each part `cuts` make, each the place it lies above, none
/// for the first, and the place it ends at, included, none for the last.
/// None if a cut is not one or they do not ascend.
fn parts_of(cuts: &[Vec<u8>]) -> Option<Vec<(Option<Place>, Option<Place>)>> {
    let places = cuts.iter().map(|c| place_of(c)).collect::<Option<Vec<Place>>>()?;
    if places.windows(2).any(|pair| pair.first() >= pair.last()) {
        return None;
    }
    let lows = std::iter::once(None).chain(places.iter().copied().map(Some));
    let highs = places.iter().copied().map(Some).chain(std::iter::once(None));
    Some(lows.zip(highs).collect())
}

/// Whether `place` is of the part from above `low` to `high`, included.
fn holds((low, high): (Option<Place>, Option<Place>), place: Place) -> bool {
    low.is_none_or(|l| place > l) && high.is_none_or(|h| place <= h)
}

/// The entries of a bucket, each its reversed hash, key and value, of the
/// part within `bounds`, each its key and value.
fn within(entries: Vec<Reversed>, bounds: (Option<Place>, Option<Place>)) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
    let mut mine = Vec::with_capacity(entries.len());
    for (hash, key, value) in entries {
        if holds(bounds, (hash, row_of(&value)?)) {
            mine.push((key, value));
        }
    }
    Ok(mine)
}

/// \[DESIGN\] (RULES.md D1570, D1572) Whether a hash index cuts a probe
/// of `probe`'s kind. A function's call is no probe of a hash index
/// (`search`). Every other kind is cut, a probe it finds nothing of into
/// one empty part. It is of the kind alone, as EXPLAIN shows the cut
/// before the read (`index::scan_cut_order`).
pub(in crate::index) fn cut_probe(probe: &Probe) -> bool {
    match probe {
        Probe::All | Probe::Columns(_) | Probe::Compare { .. } | Probe::Prefix { .. } | Probe::Range { .. } | Probe::Xml(_) => true,
        Probe::Predicate { .. } => false,
    }
}

impl HashIndex {
    /// \[DESIGN\] (RULES.md D1572) The cuts of `probe`'s entries into up
    /// to about `most` parts (`Index::cuts`).
    pub(super) fn cut(&self, probe: &Probe, most: usize) -> Option<Vec<Vec<u8>>> {
        if !cut_probe(probe) {
            return None;
        }
        match self.lookup(probe) {
            Lookup::Nothing => Some(Vec::new()),
            Lookup::Every => Some(self.table.cuts(most).into_iter().map(|run| cut_of((run, RowId::MAX))).collect()),
            Lookup::Key { key, .. } => self.key_cuts(&key, most).ok(),
        }
    }

    /// Rows cutting the entries of `key`, encoded, into up to about `most`
    /// parts. They are read twice, to count them, and then to keep an
    /// evenly spaced sample of them, whose rows, sorted, are cut at.
    fn key_cuts(&self, key: &[u8], most: usize) -> Result<Vec<Vec<u8>>> {
        let mut count = 0_usize;
        for row in self.rows_of(key) {
            row?;
            count = count.saturating_add(1);
        }
        let parts = most.max(1);
        let stride = count.div_ceil(parts.saturating_mul(SAMPLED_PER_PART)).max(1);
        let mut sample = Vec::new();
        for row in self.rows_of(key).step_by(stride) {
            sample.push(row?);
        }
        sample.sort_unstable();
        let step = sample.len().div_ceil(parts).max(1);
        let hash = reversed_of(key);
        let mut rows: Vec<RowId> = sample.into_iter().skip(step).step_by(step).collect();
        rows.dedup();
        // Each cut lies just below a sampled row, so no part is empty.
        Ok(rows.into_iter().map(|row| cut_of((hash, row.saturating_sub(1)))).collect())
    }

    /// \[DESIGN\] (RULES.md D1572) `probe`'s entries cut at `cuts`, each
    /// part read apart (`Index::ranges_at`).
    pub(super) fn cut_at(self: Arc<Self>, probe: &Probe, cuts: &[Vec<u8>]) -> Option<Vec<Entries>> {
        if !cut_probe(probe) {
            return None;
        }
        let (parts, lookup) = (parts_of(cuts)?, self.lookup(probe));
        let each = parts.into_iter().map(|bounds| -> Entries {
            match &lookup {
                Lookup::Nothing => Box::new(std::iter::empty()),
                Lookup::Every => self.every_within(probe, bounds),
                Lookup::Key { key, checked } => self.key_within(probe, (key, *checked), bounds),
            }
        });
        Some(each.collect())
    }

    /// The entries `probe` checks of every bucket within `bounds`.
    fn every_within(self: &Arc<Self>, probe: &Probe, bounds: (Option<Place>, Option<Place>)) -> Entries {
        let from = bounds.0.map_or(0, |(hash, _)| hash);
        let to = bounds.1.map_or(u64::MAX, |(hash, _)| hash);
        let (types, probe, owner) = (self.types.clone(), probe.clone(), Arc::clone(self));
        let buckets = Arc::clone(&self.table).scan_part((from, to));
        Box::new(buckets.flat_map(move |bucket| {
            let _entries_owner = &owner;
            let kept = bucket.and_then(|entries| answering(within(entries, bounds)?, &types, &probe));
            match kept {
                Ok(found) => found.into_iter().map(Ok).collect::<Vec<_>>(),
                Err(e) => vec![Err(e)],
            }
        }))
    }

    /// The entries of `key`, encoded, within `bounds`, if the key answers
    /// `probe`, checked if `checked`.
    fn key_within(self: &Arc<Self>, probe: &Probe, (key, checked): (&[u8], bool), bounds: (Option<Place>, Option<Place>)) -> Entries {
        let decoded: Key = match self.answers(key, checked, probe) {
            Ok(Some(decoded)) => decoded,
            Ok(None) => return Box::new(std::iter::empty()),
            Err(e) => return Box::new(std::iter::once(Err(e))),
        };
        let (hash, owner) = (reversed_of(key), Arc::clone(self));
        Box::new(self.rows_of(key).filter_map(move |row| {
            let _entries_owner = &owner;
            match row {
                Ok(row) => holds(bounds, (hash, row)).then(|| Ok((decoded.clone(), row))),
                Err(e) => Some(Err(e)),
            }
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md R-TEST-8, D1572. MC/DC of `holds`, a
    /// place within a part's bounds. The lower holds (none, or the place
    /// above it) and the upper (none, or the place at or below it), each
    /// shown alone to decide it, at a bound and either side.
    #[test]
    fn a_place_is_of_its_part_mcdc() {
        let (low, high) = (Some((5, 10)), Some((9, 0)));
        assert!(holds((low, high), (7, 0)), "both hold");
        assert!(!holds((low, high), (5, 10)), "at the lower, which is the part's below");
        assert!(holds((low, high), (5, 11)), "past the lower by its row");
        assert!(!holds((low, high), (9, 1)), "past the upper by its row");
        assert!(holds((low, high), (9, 0)), "at the upper, included");
        assert!(holds((None, None), (0, 0)) && holds((None, high), (0, 0)) && holds((low, None), (u64::MAX, 0)), "no bound holds");
    }

    /// Verifies: [DESIGN] RULES.md D1572. Cuts make one part more than
    /// they are, each above the cut before and up to its own; ones of
    /// other bytes, or not ascending, make none.
    #[test]
    fn cuts_bound_their_parts() {
        let cuts = [cut_of((1, 2)), cut_of((3, 4))];
        assert_eq!(parts_of(&cuts), Some(vec![(None, Some((1, 2))), (Some((1, 2)), Some((3, 4))), (Some((3, 4)), None)]));
        assert_eq!(parts_of(&[]), Some(vec![(None, None)]));
        assert_eq!(parts_of(&[cut_of((3, 4)), cut_of((1, 2))]), None);
        assert_eq!(parts_of(&[vec![0; CUT_BYTES - 1]]), None);
        assert_eq!(place_of(&cut_of((u64::MAX, 7))), Some((u64::MAX, 7)));
    }
}
