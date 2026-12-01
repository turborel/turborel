//! \[DESIGN\] The ranges of a B-link index's entry keys a probe reads
//! (`blink.rs`), and their cuts into parts for parallel reads.

use std::ops::Bound;

use super::BLinkIndex;
use crate::error::Result;

pub(super) use crate::index::key::after;

/// The keys beginning with `prefix`, each checked if `checked`.
pub(super) fn within(prefix: Vec<u8>, checked: bool) -> Range {
    let upper = after(&prefix);
    Range { lower: Bound::Included(prefix), upper, checked }
}

/// As `after`, as a lower bound of the keys from it on.
pub(super) fn from_after(prefix: &[u8]) -> Option<Bound<Vec<u8>>> {
    match after(prefix) {
        Bound::Excluded(next) => Some(Bound::Included(next)),
        Bound::Included(_) | Bound::Unbounded => None,
    }
}

/// The bounds of the entries' keys a probe reads, and whether each key
/// read must be checked against the probe. It need not be if the bounds
/// are exact.
pub(super) struct Range {
    pub(super) lower: Bound<Vec<u8>>,
    pub(super) upper: Bound<Vec<u8>>,
    pub(super) checked: bool,
}

impl Range {
    /// Every entry, each checked if `checked`.
    pub(super) fn all(checked: bool) -> Range {
        Range { lower: Bound::Unbounded, upper: Bound::Unbounded, checked }
    }
}

impl BLinkIndex {
    /// \[DESIGN\] (RULES.md D297) The keys of its tree's inner nodes that
    /// cut `range` into up to about `most` parts, in order
    /// (`engine/tree/cuts.rs`).
    pub(super) fn cut_keys(&self, range: &Range, most: usize) -> Result<Vec<Vec<u8>>> {
        self.tree.cuts(range.lower.as_ref().map(Vec::as_slice), range.upper.as_ref().map(Vec::as_slice), most)
    }
}

/// \[DESIGN\] (RULES.md D297, D1508) `range` cut at `cuts` into parts, in
/// order. A key equal to a cut is of the part below it, as of the child
/// left of it (`engine/tree/node.rs`). None if the cuts do not ascend, as
/// no tree gives them so.
pub(super) fn cut_at(range: Range, cuts: &[Vec<u8>]) -> Option<Vec<Range>> {
    if cuts.windows(2).any(|pair| pair.first() >= pair.last()) {
        return None;
    }
    let mut lower = range.lower;
    let mut parts = Vec::with_capacity(cuts.len().saturating_add(1));
    for cut in cuts {
        let upper = Bound::Included(cut.clone());
        parts.push(Range { lower: std::mem::replace(&mut lower, Bound::Excluded(cut.clone())), upper, checked: range.checked });
    }
    parts.push(Range { lower, upper: range.upper, checked: range.checked });
    Some(parts)
}
