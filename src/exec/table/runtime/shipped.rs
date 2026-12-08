//! \[EXTENSION\] (RULES.md D3774) A runtime filter sent to another range
//! with the scan it is told, so the range drops there the rows the join
//! here would drop, before they travel. That is the semi-join reduction
//! of a distributed query [Bernstein and Chiu, "Using Semi-Joins to Solve
//! Relational Queries", JACM 28(1), 1981], the keys sent compressed in a
//! Bloom filter as in a Bloomjoin [Mackert and Lohman, "R* Optimizer
//! Validation and Performance Evaluation for Distributed Queries", VLDB
//! 1986]. Its range, its spans, its key set and its bitmap go as they
//! are. Its Bloom filter goes with the seed of its words' hashes, unless
//! its keys are hashed by the keyed hash of this process (RULES.md D357),
//! whose key never leaves it, or by a grouping's unpadded keys; the range
//! then judges by the rest, and the filter here judges the rows again as
//! they arrive. A filter of nothing a range can judge is not sent.

use std::sync::Arc;
use std::sync::atomic::AtomicUsize;

use super::super::hash::Seed;
use super::{RuntimeFilter, TRIED};
use crate::bytes::{Put, Reader};
use crate::error::Result;
use crate::storage::{Held, Members};

/// Writes an optional list of words.
fn put_words(out: &mut Vec<u8>, words: Option<&[u64]>) {
    out.put_u8(u8::from(words.is_some()));
    if let Some(words) = words {
        out.put_u32(u32::try_from(words.len()).unwrap_or(u32::MAX));
        for w in words {
            out.put_u64(*w);
        }
    }
}

/// The words `put_words` wrote.
fn words(r: &mut Reader<'_>) -> Result<Option<Vec<u64>>> {
    if r.u8()? == 0 {
        return Ok(None);
    }
    let count = r.u32()?;
    (0..count).map(|_| r.u64()).collect::<Result<Vec<u64>>>().map(Some)
}

/// A word of a whole number, as its bits.
fn word(n: i64) -> u64 {
    u64::from_be_bytes(n.to_be_bytes())
}

/// The whole number `word` wrote.
fn number(w: u64) -> i64 {
    i64::from_be_bytes(w.to_be_bytes())
}

impl RuntimeFilter {
    /// \[EXTENSION\] Writes what another range can judge of it, and gives
    /// whether that is anything.
    pub(in crate::exec) fn put_shipped(&self, out: &mut Vec<u8>) -> bool {
        let bloom = self.bloom.as_deref().filter(|_| !self.keyed && !self.seed.any_unpadded());
        if self.range.is_none() && bloom.is_none() {
            return false;
        }
        out.put_u8(u8::from(self.nulls));
        out.put_u8(u8::from(self.range.is_some()));
        if let Some((least, most, scale)) = self.range {
            out.put_u64(word(least));
            out.put_u64(word(most));
            out.put_u32(scale);
        }
        put_words(out, self.keys.as_ref().map(|k| k.iter().map(|n| word(*n)).collect::<Vec<u64>>()).as_deref());
        let spans: Option<Vec<u64>> = self.spans.as_ref().map(|s| s.iter().flat_map(|&(a, b)| [word(a), word(b)]).collect());
        put_words(out, spans.as_deref());
        put_words(out, self.bitmap.as_deref());
        put_words(out, bloom);
        out.put_u64(self.seed.word_seed());
        true
    }

    /// \[EXTENSION\] The filter `put_shipped` wrote, judging as it did
    /// where it was made.
    ///
    /// # Errors
    ///
    /// SQLCODE -919 if the bytes are cut short.
    pub(in crate::exec) fn shipped(r: &mut Reader<'_>) -> Result<RuntimeFilter> {
        let nulls = r.u8()? != 0;
        let range = if r.u8()? == 0 { None } else { Some((number(r.u64()?), number(r.u64()?), r.u32()?)) };
        let keys = words(r)?.map(|w| w.into_iter().map(number).collect::<Vec<i64>>());
        let spans = words(r)?
            .map(|w| w.chunks(2).map(|p| (number(p.first().copied().unwrap_or(0)), number(p.last().copied().unwrap_or(0)))).collect());
        let bitmap = words(r)?;
        let bloom = words(r)?;
        let seed = Seed::of_word(r.u64()?);
        // What a column store's scan is told, of the exact keys alone.
        let members = range.and_then(|(least, _, scale)| {
            let told = match (&bitmap, &keys) {
                (Some(bits), _) => Held::Bits { least, words: bits.clone() },
                (None, Some(keys)) => Held::Keys(keys.clone()),
                (None, None) => return None,
            };
            Some(Arc::new(Members::new(told, scale, TRIED)))
        });
        Ok(RuntimeFilter {
            nulls,
            range,
            keys,
            spans,
            bitmap,
            bloom,
            seed,
            keyed: false,
            members,
            judged: AtomicUsize::new(0),
            kept: AtomicUsize::new(0),
            batches: AtomicUsize::new(0),
            summed: AtomicUsize::new(0),
        })
    }
}
