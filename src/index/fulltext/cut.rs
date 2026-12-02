//! \[DESIGN\] (RULES.md D1578, D297, D1508) A full-text index's searches
//! cut into parts by row. A cut is a row id, its eight bytes big-endian,
//! and part n holds the documents of the rows above cut n-1 up to cut n,
//! that row included. Documents are numbered by their rows (`numbers.rs`,
//! D1577), so a part is the span of numbers from the first of its first
//! row to the last of its last, and a term's postings in it are a run of
//! its blocks. Row ids are the log's, the same on every member, so a part
//! holds the same documents on every member's copy, whatever order it
//! added them in and however its tree and blocks are shaped.
//!
//! Every document, `Probe::All`, is a part's run of document entries,
//! keyed by row. TEXT_MATCHES is its terms' cursors met within the span,
//! each seeking to the span's first number past the blocks before it.
//! CONTAINS is its plan's stream within the span, its cursors, number
//! entries and checks of places alike. A search of the whole index is a
//! search of one part holding every row.
//!
//! The cuts are chosen where the tree's inner nodes cut the entries the
//! search reads most of, so the parts read about as much each. For every
//! document they are the document entries', keyed by row. The others are
//! keyed by number, and a cut there is the row of the number it falls in.
//! For TEXT_MATCHES they are the blocks of its term of fewest documents,
//! whose postings every match is one of, or the number entries' where a
//! rare term's few blocks would cut it into fewer parts. For CONTAINS,
//! and words all stop words, they are the number entries', one for each
//! document. Only where a part ends depends on the copy cut first, never
//! what a part holds.

use std::ops::Bound;

use super::FullTextIndex;
use super::keys::{DOCUMENT, DocNo, NUMBER, POSTING, TermStatistics, block_range, statistic_key, tag_range};
use super::numbers::{MOST_ROW, SEQUENCE_BITS, first_of, last_of};
use crate::fulltext::pattern::CONTAINS;
use crate::index::Probe;
use crate::storage::RowId;

/// A part's documents, from its first number to its last, both included.
pub(super) type Span = (DocNo, DocNo);

/// The span of every document.
pub(super) const WHOLE: Span = (0, DocNo::MAX);

/// Bytes of a cut, a row id.
const CUT_BYTES: usize = size_of::<RowId>();

/// The spans of the parts `cuts` make, in order, part n the rows above
/// cut n-1 up to cut n; none for a part of no rows, the one past a cut of
/// the last row. None if a cut is not a row's bytes, or they do not
/// ascend, as `cuts` never gives them.
pub(super) fn spans(cuts: &[Vec<u8>]) -> Option<Vec<Option<Span>>> {
    let rows: Vec<RowId> =
        cuts.iter().map(|cut| <[u8; CUT_BYTES]>::try_from(cut.as_slice()).ok().map(RowId::from_be_bytes)).collect::<Option<_>>()?;
    if rows.windows(2).any(|pair| pair.first() >= pair.last()) {
        return None;
    }
    let mut out = Vec::with_capacity(rows.len().saturating_add(1));
    let mut first = Some(0);
    for row in &rows {
        out.push(first.map(|first| (first, last_of(*row))));
        first = row.checked_add(1).filter(|next| *next <= MOST_ROW).map(first_of);
    }
    out.push(first.map(|first| (first, DocNo::MAX)));
    Some(out)
}

/// The row a cut of the tree's entries under `prefix` names, of the eight
/// bytes after it, those cut short read as 0, so any key cuts at a row.
/// They are a row's id shifted right `shift` bits, 0 for entries keyed by
/// row and a sequence's for those keyed by number.
fn row_at(key: &[u8], prefix: &[u8], shift: u32) -> Option<RowId> {
    let rest = key.strip_prefix(prefix)?;
    let mut row = [0_u8; CUT_BYTES];
    for (to, from) in row.iter_mut().zip(rest) {
        *to = *from;
    }
    Some(RowId::from_be_bytes(row) >> shift)
}

/// \[DESIGN\] (RULES.md D1570, D1578) Whether a full-text index cuts a
/// probe of `probe`'s kind, a read of every document or a function's
/// call, the two it answers. It is of the kind alone, as EXPLAIN shows the
/// cut before the read (`index::scan_cut_order`). A call whose words
/// cannot be read is the run's to find.
pub(in crate::index) fn cut_probe(probe: &Probe) -> bool {
    match probe {
        Probe::All | Probe::Predicate { .. } => true,
        Probe::Columns(_) | Probe::Compare { .. } | Probe::Prefix { .. } | Probe::Range { .. } | Probe::Xml(_) => false,
    }
}

impl FullTextIndex {
    /// `cuts`, up to about `most` rows cutting `probe`'s documents into
    /// parts reading about as much each. None for a probe it does not
    /// answer.
    pub(super) fn cut_rows(&self, probe: &Probe, most: usize) -> Option<Vec<Vec<u8>>> {
        let range = self.cut_range(probe)?;
        let mut rows = self.rows_cut(&range, most)?;
        // A rare term's blocks may share a leaf, and cut it into fewer
        // parts than the number entries, one for each document, cut it.
        if range.0.first() == Some(&POSTING) {
            let every = self.rows_cut(&(vec![NUMBER], tag_range(NUMBER).1, SEQUENCE_BITS), most)?;
            if every.len() > rows.len() {
                rows = every;
            }
        }
        Some(rows.into_iter().map(|row| row.to_be_bytes().to_vec()).collect())
    }

    /// The rows the tree's inner nodes cut the entries of `range` at, as
    /// `cut_range` gives it, up to about `most`.
    pub(super) fn rows_cut(&self, (prefix, upper, shift): &(Vec<u8>, Vec<u8>, u32), most: usize) -> Option<Vec<RowId>> {
        let keys = self.tree.cuts(Bound::Included(prefix), Bound::Excluded(upper), most).ok()?;
        let mut rows: Vec<RowId> = keys.iter().filter_map(|key| row_at(key, prefix, *shift)).collect();
        rows.dedup();
        Some(rows)
    }

    /// The entries `cut_rows` cuts `probe` by, as the prefix of their keys
    /// before the row or number, the bound past them, and the shift of a
    /// row's id in them (`row_at`).
    pub(super) fn cut_range(&self, probe: &Probe) -> Option<(Vec<u8>, Vec<u8>, u32)> {
        if !cut_probe(probe) {
            return None;
        }
        let numbers = || (vec![NUMBER], tag_range(NUMBER).1, SEQUENCE_BITS);
        let words = match probe {
            Probe::All => return Some((vec![DOCUMENT], tag_range(DOCUMENT).1, 0)),
            Probe::Predicate { predicate, value } => {
                if predicate.function.0.name() == CONTAINS {
                    return Some(numbers());
                }
                value
            }
            Probe::Columns(_) | Probe::Compare { .. } | Probe::Prefix { .. } | Probe::Range { .. } | Probe::Xml(_) => return None,
        };
        let mut fewest: Option<(u64, Vec<u8>)> = None;
        for term in self.terms_of(words).ok()?.unwrap_or_default() {
            let found = self.tree.get(&statistic_key(&term)).ok()?;
            let documents = found.map_or(Ok(TermStatistics::default()), |b| TermStatistics::decode(&b)).ok()?.documents;
            if fewest.as_ref().is_none_or(|(least, _)| documents < *least) {
                fewest = Some((documents, term));
            }
        }
        Some(fewest.map_or_else(numbers, |(_, term)| {
            let (prefix, upper) = block_range(&term);
            (prefix, upper, SEQUENCE_BITS)
        }))
    }
}

// Unit tests of spans of cuts and rows of keys (RULES.md R-TEST-1,
// R-TEST-2). Cuts of every probe are in `tests/cut.rs`.
#[cfg(test)]
mod tests;
