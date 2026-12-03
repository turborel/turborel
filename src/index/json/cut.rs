//! \[DESIGN\] (RULES.md D1574) A json index's searches cut into parts.
//! Every entry is read by its documents' entries, keyed by row and then
//! hash, so a read of every entry is cut at those keys. A call is read of
//! postings, each keyed by its term and then the hash and row of its
//! document, so a call's search is cut in the order of hash and row, at
//! the keys of the entries that find a document's rows by its hash, which
//! are in that order too. A part merges only its range of each term's
//! postings. A document's hash is of its value alone, and a row's id is
//! logged, so the cuts mean the same documents on every member, whatever
//! its tree's shape.

use std::ops::Bound;
use std::sync::Arc;

use super::JsonIndex;
use super::keys::{DOCUMENT, HASHED, tag_range};
use super::search::{every_within, search_within};
use crate::index::tree_cut::{self, KeyRange};
use crate::index::{Entries, Probe};

/// The keys of the tree `tag`'s entries lie within.
fn tagged(tag: u8) -> KeyRange {
    let (low, high) = tag_range(tag);
    (Bound::Included(low), Bound::Excluded(high))
}

/// Whether `probe` is a call a json index answers.
fn call(probe: &Probe) -> bool {
    if let Probe::Predicate { predicate, .. } = probe { predicate.function.0.json_probe().is_some() } else { false }
}

/// \[DESIGN\] (RULES.md D1570, D1574) Whether a json index cuts a probe of
/// `probe`'s kind, a read of every entry or a call it answers. It is of
/// the probe alone, as EXPLAIN shows the cut before the read
/// (`index::scan_cut_order`).
pub(in crate::index) fn cut_probe(probe: &Probe) -> bool {
    matches!(probe, Probe::All) || call(probe)
}

/// Up to about `most` cuts of `probe`'s entries in `index`. Of every
/// entry they are keys of its documents' entries. Of a call they are the
/// hash and row of documents, its inner keys of the hashes' entries less
/// their tag. None of any other probe.
pub(super) fn cuts(index: &JsonIndex, probe: &Probe, most: usize) -> Option<Vec<Vec<u8>>> {
    if !cut_probe(probe) {
        return None;
    }
    if matches!(probe, Probe::All) {
        return tree_cut::cuts(&index.tree, &tagged(DOCUMENT), most);
    }
    let keys = tree_cut::cuts(&index.tree, &tagged(HASHED), most)?;
    let mut docs: Vec<Vec<u8>> = keys.into_iter().filter_map(|key| key.get(1..).map(<[u8]>::to_vec)).collect();
    docs.dedup();
    Some(docs)
}

/// `probe`'s entries in `index` cut at `cuts`, each part read apart.
pub(super) fn ranges_at(index: &Arc<JsonIndex>, probe: &Probe, cuts: &[Vec<u8>]) -> Option<Vec<Entries>> {
    if !cut_probe(probe) {
        return None;
    }
    if matches!(probe, Probe::All) {
        let parts = tree_cut::parts(tagged(DOCUMENT), cuts)?;
        return Some(parts.into_iter().map(|part| every_within(index, part)).collect());
    }
    let parts = tree_cut::parts((Bound::Unbounded, Bound::Unbounded), cuts)?;
    Some(parts.iter().map(|part| search_within(index, probe, Some(part))).collect())
}
