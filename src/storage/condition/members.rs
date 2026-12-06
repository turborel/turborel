//! \[DESIGN\] (RULES.md D1294) The keys a hash join's runtime filter
//! holds, as a scan is told them (`Conjunct::Among`). Of an exact key, they
//! are the filter's bitmap of a dense range, its set of a few keys, or its
//! blocked Bloom filter of their hashes (`exec/table/runtime.rs`). A column
//! store's scan asks it of each integer of the key's column before it
//! decodes the other columns (`engine/columns/judged.rs`). It asks once a
//! run where the column is kept as runs. So a run of which the filter keeps
//! few rows is decoded at those rows alone.
//!
//! A bitmap and a key set say exactly whether a built key equals an
//! integer. A Bloom filter may say so of an integer no built key equals.
//! A scan that leaves a row out is right either way, because no built row
//! matches a row these do not hold. The join's own filter step or its probe
//! judges again a row a Bloom filter keeps wrongly. So the scan's answer
//! only spares work.
//!
//! The Bloom filter is asked the hash the join made of its keys
//! (`exec/table/join/keys.rs`). Of a whole number below 2^51 in magnitude,
//! that is XXH3-64, by the join's seed, of the bits of the `f64` equal to
//! it. An integer of another scale, or one too large, is not asked and is
//! kept.
//!
//! A vector of keys not kept as runs is asked of a Bloom filter at once
//! (`Members::bloom_kept`, RULES.md D3986). The kernels hash every key's
//! word in one pass and probe the filter with the hashes in another, as
//! Polychroniou, Raghavan and Ross (SIGMOD 2015) vectorize a hash and a
//! Bloom filter's probe over a vector of keys, and as the join's own
//! filter step judges a batch.
//!
//! It counts the rows the scan asked it of in its first runs, and those it
//! kept. A run of which the scan keeps one row in a few or more is given
//! whole (`engine/rows/frozen/batches/run.rs`), so asking the filter of it
//! spared nothing. Once those first runs are counted, the scan asks it only
//! while it kept less than that share of them.

use std::sync::atomic::{AtomicUsize, Ordering};

use crate::hash::xxhash::Words;
use crate::kernels::Kernels;
use crate::kernels::portable::bloom::may_hold;
use crate::storage::Ints;
use crate::storage::mask::index;

/// \[DESIGN\] 1.5 × 2^52. A whole number below 2^51 in magnitude is added
/// to it in a double's bits to give the `f64` equal to that number, as the
/// join hashes its keys (`exec/table/join/keys.rs`).
const MAGIC: f64 = 6_755_399_441_055_744.0_f64;

/// \[DESIGN\] 2^51. A whole number below this in magnitude gives its `f64`
/// exactly by `MAGIC`.
const MAGIC_UNITS: u64 = 1_u64 << 51_u32;

/// \[DESIGN\] The bits of a word of a bitmap.
const WORD_BITS: usize = 64;

/// How the keys are held.
#[derive(Debug)]
pub enum Held {
    /// A bit of each value from `least` on, set if a built key is it.
    Bits {
        /// The least built key.
        least: i64,
        /// The bits, 64 a word.
        words: Vec<u64>,
    },
    /// The distinct built keys, ascending.
    Keys(Vec<i64>),
    /// The words of a blocked Bloom filter of the keys' hashes, and the
    /// hash of a word by the join's seed.
    Bloom {
        /// The filter's words.
        words: Vec<u64>,
        /// XXH3-64 of a word by the join's seed.
        hash: Words,
        /// That seed, as the kernels' hash of words takes it.
        seed: u64,
    },
}

/// \[DESIGN\] (RULES.md D1294) The keys of a hash join's runtime filter a
/// scan is told, units of `scale`, and what the scan's first runs kept.
#[derive(Debug)]
pub struct Members {
    held: Held,
    /// The scale of the built keys' units.
    scale: u32,
    /// The runs a scan counts before it may stop asking.
    tried: usize,
    /// The runs counted so far, which may pass `tried`.
    runs: AtomicUsize,
    /// The rows asked of in the runs counted.
    asked: AtomicUsize,
    /// The rows kept of those.
    kept: AtomicUsize,
}

impl Members {
    /// The keys `held`, units of `scale`, with a scan's first `tried` runs
    /// counted.
    pub fn new(held: Held, scale: u32, tried: usize) -> Members {
        Members { held, scale, tried, runs: AtomicUsize::new(0), asked: AtomicUsize::new(0), kept: AtomicUsize::new(0) }
    }

    /// Whether a built key may equal the integer `u` of `scale`. A bitmap or
    /// a key set answers exactly. A Bloom filter answers true of every
    /// integer a built key equals and of few others. It is true of an
    /// integer it cannot be asked of, such as one of another scale than the
    /// keys'.
    pub fn may_hold(&self, u: i64, scale: u32) -> bool {
        if scale != self.scale {
            return true;
        }
        match &self.held {
            Held::Bits { least, words } => {
                let place = u.checked_sub(*least).and_then(|p| usize::try_from(p).ok());
                place.is_some_and(|p| words.get(p.div_euclid(WORD_BITS)).is_some_and(|w| (w >> (p % WORD_BITS)) & 1 == 1))
            }
            Held::Keys(keys) => keys.binary_search(&u).is_ok(),
            Held::Bloom { words, hash, .. } => {
                if scale != 0 || u.unsigned_abs() >= MAGIC_UNITS {
                    return true;
                }
                may_hold(words, hash.hash(word_of(u)))
            }
        }
    }

    /// \[DESIGN\] (RULES.md D3986) The rows of `given`, or of all, of
    /// `ints` whose key a Bloom filter may hold, as `may_hold` says of
    /// each, asked of the vector at once. The words of the keys it can be
    /// asked of are hashed by the kernels' hash of words, by the join's
    /// seed, and the hashes probed by their Bloom probe. A null is never
    /// kept, and a key too large to ask is. None if the keys are held
    /// otherwise, or `ints` is of another scale, which the caller asks key
    /// by key.
    pub fn bloom_kept(&self, ints: &Ints, given: Option<&[u32]>, kernels: &dyn Kernels) -> Option<Vec<u32>> {
        let Held::Bloom { words, seed, .. } = &self.held else { return None };
        if ints.scale != self.scale || self.scale != 0 {
            return None;
        }
        let all = u32::try_from(ints.units.len()).unwrap_or(u32::MAX);
        let places: Box<dyn Iterator<Item = u32>> = match given {
            Some(rows) => Box::new(rows.iter().copied()),
            None => Box::new(0..all),
        };
        let (mut asked, mut keys, mut wide) = (Vec::new(), Vec::new(), Vec::new());
        for r in places {
            let Some(&u) = ints.units.get(index(r)).filter(|_| !ints.is_null(index(r))) else { continue };
            if u.unsigned_abs() >= MAGIC_UNITS {
                wide.push(r);
            } else {
                asked.push(r);
                keys.push(word_of(u).cast_signed());
            }
        }
        let mut hashes = Vec::with_capacity(keys.len());
        kernels.hash_i64(&keys, *seed, None, &mut hashes);
        let mut held = Vec::with_capacity(keys.len());
        kernels.bloom_probe(words, &hashes, &mut held);
        let mut kept: Vec<u32> = held.into_iter().filter_map(|n| asked.get(index(n)).copied()).collect();
        if !wide.is_empty() {
            kept.extend(wide);
            kept.sort_unstable();
        }
        Some(kept)
    }

    /// Whether a scan still asks it. It asks through its first runs, and
    /// after them while it kept fewer than one in `share` of the rows it was
    /// asked of in them.
    pub fn asking(&self, share: usize) -> bool {
        if self.runs.load(Ordering::Relaxed) < self.tried {
            return true;
        }
        self.kept.load(Ordering::Relaxed).saturating_mul(share) < self.asked.load(Ordering::Relaxed)
    }

    /// Counts a run a scan asked it of, of `asked` rows of which it kept
    /// `kept`, if it is among the first.
    pub fn count(&self, asked: usize, kept: usize) {
        // Nothing is written past the first runs, so the threads of a
        // statement do not pass its counts between them for every run.
        if self.runs.load(Ordering::Relaxed) >= self.tried {
            return;
        }
        let counted = self.runs.fetch_add(1, Ordering::Relaxed);
        if counted < self.tried {
            self.asked.fetch_add(asked, Ordering::Relaxed);
            self.kept.fetch_add(kept, Ordering::Relaxed);
        }
    }
}

/// The bits of the `f64` equal to `u`, a whole number below 2^51 in
/// magnitude, the word a join hashes of it (`exec/table/join/keys.rs`).
fn word_of(u: i64) -> u64 {
    (f64::from_bits(MAGIC.to_bits().wrapping_add(u.cast_unsigned())) - MAGIC).to_bits()
}

// Unit tests of what each form holds, and of when a scan stops asking
// (RULES.md R-TEST-1, R-TEST-8).
#[cfg(test)]
mod tests;
