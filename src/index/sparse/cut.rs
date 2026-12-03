//! \[DESIGN\] (RULES.md D1579, D1581) An inverted index's search cut into
//! parts by row. Its postings are kept by dimension and then row, and the
//! rows are those the log names, the same on every member of a replica
//! group, whatever its blocks' bounds, so a cut at a row means the same
//! candidates on each copy. A cut is a row id of 8 big-endian bytes, and a
//! part is the rows above the cut before it up to its own, searched as the
//! whole is (`wand.rs`), its cursors started at its first row.
//!
//! The cuts share out the span of rows the query's dimensions hold here.
//! A member cuts where it is told (RULES.md D1508), so the span need not
//! be the same there.

use crate::engine::sparse::{SparseTree, SparseVector};
use crate::storage::RowId;

/// The bytes of a cut, a row id.
const CUT_BYTES: usize = 8;

/// The cuts of `query`'s search of `tree` into up to `most` parts of its
/// span of rows. None if the tree cannot be read, so the read runs alone.
pub(super) fn cuts(tree: &SparseTree, query: &SparseVector, most: usize) -> Option<Vec<Vec<u8>>> {
    let Some((first, last)) = tree.rows_spanned(query).ok()? else { return Some(Vec::new()) };
    let span = u128::from(last.saturating_sub(first)).saturating_add(1);
    let parts = u128::try_from(most.max(1)).ok()?.min(span);
    let mut out: Vec<Vec<u8>> = Vec::new();
    for n in 1..parts {
        let at = u64::try_from(span.saturating_mul(n).div_euclid(parts)).ok()?;
        let cut = first.saturating_add(at).saturating_sub(1);
        if out.last().is_none_or(|before| before.as_slice() < cut.to_be_bytes().as_slice()) {
            out.push(cut.to_be_bytes().to_vec());
        }
    }
    Some(out)
}

/// The rows of part `n` of `cuts`, the first and the last. None if a cut
/// is not a row id, the cuts do not ascend, or there is no part `n`.
pub(super) fn rows_of(cuts: &[Vec<u8>], n: usize) -> Option<(RowId, RowId)> {
    let rows: Vec<RowId> =
        cuts.iter().map(|cut| <[u8; CUT_BYTES]>::try_from(cut.as_slice()).ok().map(RowId::from_be_bytes)).collect::<Option<_>>()?;
    if rows.windows(2).any(|pair| pair.first() >= pair.last()) || n > rows.len() {
        return None;
    }
    let first = match n.checked_sub(1) {
        Some(before) => rows.get(before)?.checked_add(1)?,
        None => 0,
    };
    let last = rows.get(n).copied().unwrap_or(RowId::MAX);
    Some((first, last))
}
