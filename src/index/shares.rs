//! \[DESIGN\] (RULES.md D1584) A nearest read cut into shares of one whole
//! search. A graph's beam walk has no part a member can walk alone and find
//! the rows the whole walk finds, since where it goes next depends on all
//! it found before. So each part walks the whole graph as the read alone
//! does, and keeps of the candidates only its share, by row. A row's share
//! is decided by the XXH3 of its row id, which the log gives every member
//! alike, so the shares are an order every member shares (RULES.md D1570).
//!
//! A cut is the greatest hash of its share, then the sequence of the last
//! change of the cutting copy's graph and that copy's fingerprint, each a
//! u64 big-endian. So the cuts ascend as their bytes do, as every method's
//! must. Part n holds the rows whose hash is above cut n - 1 up to cut n,
//! the last those above the last cut. The hashes are cut evenly, so each
//! part holds about as many candidates as another.
//!
//! The walk is the same on two copies only if their graphs are, which the
//! fingerprint shows. A copy whose sequence is not the cut's has applied
//! other changes, and declines at once, and one whose sequence is the cut's
//! compares its fingerprint, which guards against copies that drifted.

use crate::hash::xxhash::xxh3_64;
use crate::storage::RowId;

/// The fields of a cut, its hash, its sequence and its fingerprint.
const CUT_FIELDS: usize = 3;
/// The bytes of each field, a u64 big-endian.
const FIELD_BYTES: usize = size_of::<u64>();

/// \[DESIGN\] (RULES.md D1584) What a graph's whole walk does for a query,
/// as the spread's cost is weighed (`physical/parallel/spread.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Walk {
    /// The nodes its beam expands, its search list.
    pub expanded: usize,
    /// The candidates it gives, each fetched and measured by the executor.
    pub given: usize,
}

/// What stamps a copy's graph, the sequence of its last change and its
/// fingerprint.
pub type Stamp = (u64, u64);

/// \[DESIGN\] (RULES.md D1584) The cuts of a whole walk into `parts`
/// shares by the hashes of their rows, each stamped `stamp`. None if
/// `parts` is below two.
#[must_use]
pub fn share_cuts(parts: usize, stamp: Stamp) -> Option<Vec<Vec<u8>>> {
    if parts < 2 {
        return None;
    }
    let whole = u128::from(u64::MAX).checked_add(1)?;
    let parts = u128::try_from(parts).ok()?;
    let (seq, print) = stamp;
    let mut cuts = Vec::new();
    for i in 1..parts {
        let end = whole.checked_mul(i)?.checked_div(parts)?.checked_sub(1)?;
        let end = u64::try_from(end).ok()?;
        cuts.push([end.to_be_bytes(), seq.to_be_bytes(), print.to_be_bytes()].concat());
    }
    Some(cuts)
}

/// \[DESIGN\] (RULES.md D1584) A whole walk's cuts into shares, read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shares {
    ends: Vec<u64>,
    stamp: Stamp,
}

impl Shares {
    /// The shares `cuts` make. None if there is no cut, a cut is not of
    /// three words, the cuts are not of one stamp, or they do not ascend.
    #[must_use]
    pub fn of(cuts: &[Vec<u8>]) -> Option<Shares> {
        let mut ends: Vec<u64> = Vec::with_capacity(cuts.len());
        let mut stamp = None;
        for cut in cuts {
            let (words, rest) = cut.as_chunks::<FIELD_BYTES>();
            let [end, seq, print] =
                <[[u8; FIELD_BYTES]; CUT_FIELDS]>::try_from(words).ok().filter(|_| rest.is_empty())?.map(u64::from_be_bytes);
            let ascends = ends.last().is_none_or(|last| *last < end);
            let first = *stamp.get_or_insert((seq, print));
            if !ascends || first != (seq, print) {
                return None;
            }
            ends.push(end);
        }
        Some(Shares { ends, stamp: stamp? })
    }

    /// The stamp of the copy that cut them.
    #[must_use]
    pub fn stamp(&self) -> Stamp {
        self.stamp
    }

    /// How many shares there are.
    #[must_use]
    pub fn count(&self) -> usize {
        self.ends.len().saturating_add(1)
    }

    /// Whether share `n` holds `row`.
    #[must_use]
    pub fn holds(&self, n: usize, row: RowId) -> bool {
        self.share_of(row) == n
    }

    /// The share of `row`, the count of ends below its hash.
    fn share_of(&self, row: RowId) -> usize {
        let hash = xxh3_64(&row.to_le_bytes());
        self.ends.partition_point(|end| *end < hash)
    }
}

/// \[DESIGN\] (RULES.md D1584) Whether a copy whose own sequence is `seq`
/// may walk parts cut by a copy stamped `theirs`. Its sequence must be the
/// cut's, else it declines with nothing computed, and then its fingerprint,
/// asked of `print` only so, must be the cut's. A copy that knows neither
/// declines.
pub fn walks_alike(seq: Option<u64>, print: &mut dyn FnMut() -> Option<u64>, theirs: Stamp) -> bool {
    let (their_seq, their_print) = theirs;
    seq == Some(their_seq) && print() == Some(their_print)
}

// Unit tests of the shares' cuts, their reading and the check of a copy's
// stamp (RULES.md R-TEST-1, R-TEST-8).
#[cfg(test)]
mod tests;
