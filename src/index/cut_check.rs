//! \[DESIGN\] (RULES.md D297, D1508, D1570) Checks every method's unit
//! tests share, of an index cut into morsels. The morsels of a probe hold
//! the entries its search finds, each once, and the morsels of a copy of
//! the index built otherwise, cut where the first was cut, hold the same
//! entries morsel by morsel, as a member of a replica group holds them. A
//! populated index cuts each kind of probe exactly when its method says,
//! before the read, that it cuts it.

use std::sync::Arc;

use super::xml::XmlProbe;
use super::{ColumnComparison, Entries, Index, KeyOrder, Predicate, Probe};
use crate::storage::RowId;
use crate::value::{CompOp, Value};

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

/// The operators of a comparison.
const OPERATORS: [CompOp; 6] = [CompOp::Eq, CompOp::Ne, CompOp::Lt, CompOp::Le, CompOp::Gt, CompOp::Ge];

/// A call of a function no built-in method answers, UPPER of the key's
/// first column, a probe of the call kind any method may be asked.
pub(crate) fn any_call() -> Probe {
    let function = crate::functions::Registry::with_set_functions().scalar("UPPER").unwrap();
    Probe::Predicate { predicate: Box::new(Predicate { function, column: 0, argument: Some(0) }), value: Value::Null }
}

/// One probe of each kind a plan may hold, every one compared with
/// `value`: every entry, comparisons of columns, a comparison by each
/// operator, a prefix of no next column and one of a next column compared
/// by each operator, a range, each of `calls` and an XML query of lookups
/// and one the index answers.
pub(crate) fn every_kind(value: &Value, calls: Vec<Probe>) -> Vec<Probe> {
    let compared = |op: CompOp| ColumnComparison { column: 0, op, value: value.clone() };
    let mut out = vec![Probe::All, Probe::Columns(vec![compared(CompOp::Eq)]), Probe::Columns(vec![compared(CompOp::Lt)])];
    for op in OPERATORS {
        out.push(Probe::Compare { op, value: value.clone() });
        out.push(Probe::Prefix { equal: vec![value.clone()], then: Some((op, value.clone())) });
    }
    out.push(Probe::Prefix { equal: vec![value.clone()], then: None });
    let (low, high) = (Box::new((CompOp::Ge, value.clone())), Box::new((CompOp::Le, value.clone())));
    out.push(Probe::Range { equal: Vec::new(), low, high });
    out.extend(calls);
    for answered in [false, true] {
        out.push(Probe::Xml(Box::new(XmlProbe { queries: Vec::new(), answered, lookups: Vec::new(), any: false })));
    }
    out
}

/// Asserts that `index`, of `method`, populated, gives cuts of each of
/// `probes`, and cuts its search at them, exactly when its method cuts the
/// probe as the plan takes it (`index::scan_cut_order`, RULES.md D1570),
/// and that it gives no part of a probe its method does not cut. Gives how
/// many of them it cuts.
pub(crate) fn agrees(index: &Arc<dyn Index>, method: &str, probes: &[Probe]) -> usize {
    let mut cut = 0_usize;
    for probe in probes {
        let planned = crate::index::scan_cut_order(method, probe).is_some();
        let cuts = index.cuts(probe, 4);
        assert_eq!(cuts.is_some(), planned, "{method}: {probe:?}: cut as planned");
        let parts = Arc::clone(index).ranges_at(probe, cuts.as_deref().unwrap_or_default());
        assert_eq!(parts.is_some(), planned, "{method}: {probe:?}: parts as planned");
        cut = cut.saturating_add(usize::from(planned));
    }
    cut
}
