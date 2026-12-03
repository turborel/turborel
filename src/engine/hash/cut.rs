//! \[DESIGN\] (RULES.md D1572) A linear hash table's entries in parts, by
//! the order of their keys' hashes with the bits reversed. Bucket b of a
//! table at depth d, d its level or one more if it has split, holds the
//! hashes whose low d bits are b (`hash/shape.rs`). Reversed, those are
//! the hashes whose high d bits are b's reversed, one run of the reversed
//! order. A split cuts its bucket's run in two halves, and a merge joins
//! them again. So any reversed hash cuts the entries into the same parts
//! whatever the table's level and split pointer, and a part reads only
//! the buckets whose runs meet it, those at its ends checked an entry at a
//! time. The hash of a key is the same on every platform and run (`hash`).

use std::sync::Arc;

use super::scan::Scanning;
use super::{HashTable, hash};
use crate::error::Result;

/// The bits of a hash.
const HASH_BITS: u32 = u64::BITS;

/// An entry of a part, its key's hash reversed, its key and its value.
pub type Reversed = (u64, Vec<u8>, Vec<u8>);

/// The hash `h` with its bits reversed, the order parts are cut in.
#[must_use]
pub fn reversed(h: u64) -> u64 {
    h.reverse_bits()
}

/// The hash of `key` reversed, as a part orders it.
#[must_use]
pub fn reversed_of(key: &[u8]) -> u64 {
    reversed(hash(key))
}

/// The reversed hash that ends run `run` of the `1 << depth` runs of the
/// reversed order, the last below run `run + 1`'s first. `depth` is
/// below 64.
fn run_end(run: u64, depth: u32) -> u64 {
    let width = HASH_BITS.saturating_sub(depth);
    run.saturating_add(1).checked_shl(width).map_or(u64::MAX, |next| next.wrapping_sub(1))
}

impl HashTable {
    /// \[DESIGN\] (RULES.md D1572) Up to about `most` reversed hashes, in
    /// ascending order, that cut its entries into parts of about as many
    /// buckets each. They end runs of its level's buckets, so each part is
    /// whole buckets of this table, though not of a copy otherwise shaped.
    #[must_use]
    pub fn cuts(&self, most: usize) -> Vec<u64> {
        let depth = u32::from(self.current().level);
        let runs = 1_u64.checked_shl(depth).unwrap_or(u64::MAX);
        let parts = u64::try_from(most.max(1)).unwrap_or(u64::MAX).min(runs);
        let step = runs.div_ceil(parts).max(1);
        (1..parts).filter_map(|n| n.checked_mul(step)).filter(|&run| run < runs).map(|run| run_end(run.wrapping_sub(1), depth)).collect()
    }

    /// The entries whose keys' reversed hashes lie from `from` to `to`,
    /// both included, a bucket at a time, each with its reversed hash, in
    /// no order but a bucket's. The shape does not change until what this
    /// gives is dropped, as for `scan`.
    pub fn scan_part(self: Arc<Self>, (from, to): (u64, u64)) -> impl Iterator<Item = Result<Vec<Reversed>>> + Send {
        let scanning = self.held();
        let buckets = within(&scanning, (from, to));
        let mut at = 0_usize;
        std::iter::from_fn(move || {
            let b = *buckets.get(at)?;
            at = at.saturating_add(1);
            Some(scanning.0.part_of_bucket(b, (from, to)))
        })
    }

    /// The entries of bucket `b` whose reversed hashes lie from `from` to
    /// `to`, read under its stripe's lock, each key's tree's after
    /// (`hash/overflow.rs`), as a scan reads them.
    fn part_of_bucket(&self, b: u64, (from, to): (u64, u64)) -> Result<Vec<Reversed>> {
        let _locked = self.lock(&[b]);
        let mut out = Vec::new();
        for (h, entry) in self.chain(self.head(b)?)?.1 {
            let r = reversed(h);
            if (from..=to).contains(&r) {
                out.extend(self.expanded(vec![entry])?.into_iter().map(|(k, v)| (r, k, v)));
            }
        }
        Ok(out)
    }
}

/// The buckets of `scanning`'s table, its shape held, whose runs of the
/// reversed order meet `from` to `to`. Each run of its level's from the
/// one `from` is in to the one `to` is in is one bucket, or two once it
/// has split.
fn within(scanning: &Scanning, (from, to): (u64, u64)) -> Vec<u64> {
    let shape = scanning.0.current();
    let depth = u32::from(shape.level);
    let round = shape.round();
    let top = |r: u64| r.checked_shr(HASH_BITS.saturating_sub(depth)).filter(|_| depth > 0).unwrap_or(0);
    let mut out = Vec::new();
    if from > to {
        return out;
    }
    for run in top(from)..=top(to) {
        // The bucket of the run is its number's low `depth` bits reversed.
        let b = run.reverse_bits().checked_shr(HASH_BITS.saturating_sub(depth)).filter(|_| depth > 0).unwrap_or(0);
        out.push(b);
        if b < shape.split {
            out.push(b.saturating_add(round));
        }
    }
    out
}
