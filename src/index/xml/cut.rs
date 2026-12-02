//! \[DESIGN\] (RULES.md D1575) An XML index's searches cut into parts by
//! row. Its keys hold path ids its dictionary gives as values come, so
//! another member numbers its paths otherwise, and an `xml_value` index
//! keys a value before its path. No order of its keys but the row's is
//! the same on every member, so a part is the rows from one cut, not
//! including it, up to the next, including it, each a row id, logged and
//! the same on every member. A part of `xml_property`, keyed by row first,
//! and the rows of values that are not one document node, keyed by row,
//! read only their part's keys. A part of another method reads each
//! lookup's entries whole and keeps its part's rows, so its entries cost a
//! part what they cost the whole search, and the rows read and checked,
//! which cost more, are its own. An `xml_value` lookup compared with no
//! value reads every entry, so a probe of one is not cut.

use std::ops::Bound;
use std::sync::Arc;

use super::keys::{DOCUMENTS, MARKS, ROW};
use super::{Method, XmlIndex};
use crate::index::tree_cut;
use crate::index::{Entries, Key, Probe};
use crate::storage::RowId;
use crate::value::Value;

/// \[DESIGN\] The rows of a part, from `low` to `high`, both included. It is
/// empty if `low` is past `high`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct RowSpan {
    /// Its first row.
    pub(super) low: RowId,
    /// Its last row.
    pub(super) high: RowId,
}

impl RowSpan {
    /// Every row.
    pub(super) const ALL: RowSpan = RowSpan { low: 0, high: RowId::MAX };

    /// Whether it holds `row`.
    pub(super) fn holds(self, row: RowId) -> bool {
        self.low <= row && row <= self.high
    }

    /// Whether it holds every row.
    pub(super) fn whole(self) -> bool {
        self == RowSpan::ALL
    }

    /// The keys of a space beginning `prefix` whose next octets are a row
    /// it holds, from the first, included.
    pub(super) fn keys(self, prefix: &[u8]) -> (Vec<u8>, Bound<Vec<u8>>) {
        let low = [prefix, &self.low.to_be_bytes()].concat();
        let high = match self.high.checked_add(1) {
            Some(next) => Bound::Excluded([prefix, &next.to_be_bytes()].concat()),
            None => super::keys::after(prefix),
        };
        (low, high)
    }
}

/// The row a cut is, its eight octets big-endian.
fn row_of(cut: &[u8]) -> Option<RowId> {
    <[u8; ROW]>::try_from(cut).ok().map(RowId::from_be_bytes)
}

/// The spans of rows `cuts` cut every row into, in order. None if a cut
/// is not a row's octets or the cuts do not ascend.
pub(super) fn spans(cuts: &[Vec<u8>]) -> Option<Vec<RowSpan>> {
    let rows = cuts.iter().map(|c| row_of(c)).collect::<Option<Vec<RowId>>>()?;
    if rows.windows(2).any(|pair| pair.first() >= pair.last()) {
        return None;
    }
    let mut low = 0_u64;
    let mut out = Vec::with_capacity(rows.len().saturating_add(1));
    for &row in &rows {
        out.push(RowSpan { low, high: row });
        // Past the last row id the rest is empty.
        low = row.checked_add(1).unwrap_or(RowId::MAX);
    }
    let last = if rows.last() == Some(&RowId::MAX) { RowSpan { low: 1, high: 0 } } else { RowSpan { low, high: RowId::MAX } };
    out.push(last);
    Some(out)
}

/// \[DESIGN\] (RULES.md D1570, D1575) Whether an XML index of `method`
/// cuts a probe of `probe`'s kind. It cuts every entry and a probe of
/// lookups it does not answer from its entries alone, but not a probe of
/// `xml_value` that reads every entry (`reads_whole`). It is of the method
/// and the probe alone, as EXPLAIN shows the cut before the read
/// (`index::scan_cut_order`).
pub(in crate::index) fn cut_probe(method: Method, probe: &Probe) -> bool {
    cut_kind(probe) && !reads_whole(method, probe)
}

/// Whether `probe` is of a kind an XML index cuts, every entry or a probe
/// of lookups it does not answer from its entries alone.
fn cut_kind(probe: &Probe) -> bool {
    match probe {
        Probe::All => true,
        Probe::Xml(asked) => !asked.answered,
        Probe::Columns(_) | Probe::Compare { .. } | Probe::Prefix { .. } | Probe::Range { .. } | Probe::Predicate { .. } => false,
    }
}

/// \[DESIGN\] (RULES.md D1575) Whether a part of `probe` would read every
/// entry of an index of `method`, so it is not cut. An `xml_value` index
/// keys a value before its path, and its lookup of a path compared with no
/// value reads every entry, which each part would read again.
fn reads_whole(method: Method, probe: &Probe) -> bool {
    let Probe::Xml(asked) = probe else { return false };
    method == Method::Value && asked.lookups.iter().any(|lookup| lookup.comparisons.is_empty())
}

impl XmlIndex {
    /// Up to about `most` rows cutting its rows into parts of about as many
    /// each. They are the rows of the first marks at its tree's inner keys
    /// among its marks, sorted. The marks are in order of value, so those
    /// rows are a sample of the rows held, spread over them.
    pub(super) fn row_cuts(&self, probe: &Probe, most: usize) -> Option<Vec<Vec<u8>>> {
        if !cut_probe(self.method, probe) {
            return None;
        }
        let marks = (Bound::Included(vec![MARKS]), Bound::Excluded(vec![DOCUMENTS]));
        let keys = tree_cut::cuts(&self.tree, &marks, most)?;
        let mut rows = Vec::with_capacity(keys.len());
        for key in keys {
            let mut found =
                self.tree.scan(Bound::Included(&key), Bound::Excluded(&[DOCUMENTS][..]), crate::engine::tree::Direction::Forward);
            let Some(Ok((first, _))) = found.next() else { continue };
            let row = first.get(first.len().saturating_sub(ROW)..).and_then(row_of)?;
            rows.push(row);
        }
        rows.sort_unstable();
        rows.dedup();
        Some(rows.into_iter().map(|r| r.to_be_bytes().to_vec()).collect())
    }

    /// Its search of `probe` cut at `cuts`, each part the rows of its span.
    pub(super) fn row_ranges(self: Arc<Self>, probe: &Probe, cuts: &[Vec<u8>]) -> Option<Vec<Entries>> {
        if !cut_probe(self.method, probe) {
            return None;
        }
        let spans = spans(cuts)?;
        let each = spans.into_iter().map(|span| -> Entries {
            let rows = if let Probe::Xml(asked) = probe { Arc::clone(&self).probe_rows_in(asked, span) } else { self.every_in(span) };
            Box::new(rows.map(|row| Ok((Key(vec![Value::Null]), row?))))
        });
        Some(each.collect())
    }
}

// Unit tests of spans cut and held, each condition of their decisions
// shown to decide (RULES.md R-TEST-1, R-TEST-8).
#[cfg(test)]
mod tests {
    use super::*;

    fn cut(row: RowId) -> Vec<u8> {
        row.to_be_bytes().to_vec()
    }

    /// Verifies: [DESIGN] RULES.md D1575. Cuts at rows 9 and 20 make the
    /// spans 0 to 9, 10 to 20 and 21 on, each row in one; no cut makes one
    /// span of every row; a cut at the last row id leaves the last span
    /// empty; cuts not ascending or not a row's octets are refused.
    #[test]
    fn rows_are_cut_into_spans_each_row_in_one() {
        let cut_at = spans(&[cut(9), cut(20)]).unwrap();
        assert_eq!(cut_at, vec![RowSpan { low: 0, high: 9 }, RowSpan { low: 10, high: 20 }, RowSpan { low: 21, high: RowId::MAX }]);
        for row in [0, 9, 10, 20, 21, RowId::MAX] {
            assert_eq!(cut_at.iter().filter(|s| s.holds(row)).count(), 1, "{row}");
        }
        assert_eq!(spans(&[]).unwrap(), vec![RowSpan::ALL]);
        assert!(spans(&[]).unwrap()[0].whole());
        let last = spans(&[cut(RowId::MAX)]).unwrap();
        assert!(last[1].low > last[1].high && !last[1].holds(RowId::MAX) && last[0].holds(RowId::MAX));
        assert!(spans(&[cut(20), cut(9)]).is_none());
        assert!(spans(&[cut(9), cut(9)]).is_none());
        assert!(spans(&[vec![1, 2, 3]]).is_none());
    }

    /// Verifies: [DESIGN] RULES.md R-TEST-8, D1575. MC/DC of `holds`, `low
    /// <= row && row <= high`. A row below the span fails the first, one
    /// past it the second, and one within holds both.
    #[test]
    fn a_span_holds_a_row_by_each_condition() {
        let span = RowSpan { low: 5, high: 7 };
        assert!(!span.holds(4), "first condition false");
        assert!(!span.holds(8), "second condition false");
        assert!(span.holds(5) && span.holds(7), "both true");
    }

    /// Verifies: [DESIGN] RULES.md D1575. A span's keys of a space begin at
    /// its first row and end before the row after its last, or at the end
    /// of the space for the last row id.
    #[test]
    fn a_spans_keys_are_its_rows_in_a_space() {
        let (low, high) = RowSpan { low: 5, high: 7 }.keys(&[3]);
        assert_eq!(low, [&[3_u8][..], &5_u64.to_be_bytes()].concat());
        assert_eq!(high, Bound::Excluded([&[3_u8][..], &8_u64.to_be_bytes()].concat()));
        assert_eq!(RowSpan::ALL.keys(&[3]).1, Bound::Excluded(vec![4]));
    }
}
