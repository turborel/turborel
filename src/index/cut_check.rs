//! \[DESIGN\] (RULES.md D297, D1508, D1570) Checks every method's unit
//! tests share, of an index cut into morsels. The morsels of a probe hold
//! the entries its search finds, each once, and the morsels of a copy of
//! the index built otherwise, cut where the first was cut, hold the same
//! entries morsel by morsel, as a member of a replica group holds them.

use std::sync::Arc;

use super::{Entries, Index, KeyOrder, Probe};
use crate::storage::RowId;

/// Entries as `sorted` gives them, each its row and its key as text.
pub(crate) type Sorted = Vec<(RowId, String)>;

/// The entries of `found`, each its row and its key as text, sorted, so
/// two searches compare whatever order each gives them in.
pub(crate) fn sorted(found: Entries) -> Sorted {
    let mut out: Vec<(RowId, String)> = found.map(|entry| entry.map(|(key, row)| (row, format!("{key:?}"))).unwrap()).collect();
    out.sort();
    out
}

/// The cuts `index` gives of `probe` into up to `most` parts, and its
/// morsels cut there, each sorted. Asserts it cuts the probe and that
/// the morsels together hold what its search finds, each entry once.
pub(crate) fn covering(index: &Arc<dyn Index>, probe: &Probe, most: usize) -> (Vec<Vec<u8>>, Vec<Sorted>) {
    let cuts = index.cuts(probe, most).expect("the index cuts the probe");
    let parts: Vec<Sorted> =
        Arc::clone(index).ranges_at(probe, &cuts).expect("the index cuts at its own cuts").into_iter().map(sorted).collect();
    assert_eq!(parts.len(), cuts.len().saturating_add(1), "one morsel past each cut and one before the first");
    let mut all: Sorted = parts.iter().flatten().cloned().collect();
    all.sort();
    let serial: Sorted = sorted(Arc::clone(index).search(probe, KeyOrder::Ascending));
    assert_eq!(all, serial, "the morsels hold what the search finds, each entry once");
    (cuts, parts)
}

/// Asserts that `other`, a copy of `index` holding the same entries
/// written in another order, cut at the cuts `index` gives of `probe`,
/// has the morsels `index` has, morsel by morsel. Gives how many morsels
/// hold an entry.
pub(crate) fn alike(index: &Arc<dyn Index>, other: &Arc<dyn Index>, probe: &Probe, most: usize) -> usize {
    let (cuts, here) = covering(index, probe, most);
    let there: Vec<Sorted> =
        Arc::clone(other).ranges_at(probe, &cuts).expect("the copy cuts where the index cut").into_iter().map(sorted).collect();
    assert_eq!(here, there, "each morsel the same entries on either copy");
    here.iter().filter(|part| !part.is_empty()).count()
}
