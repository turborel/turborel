//! Tests of the probes a btree refuses, which no range of its keys answers.

use super::*;
use crate::index::xml::XmlProbe;

/// Verifies: [DESIGN] RULES.md D106. A btree gives no estimate and no
/// descent of an XML index's probe, as of a function's, and its search of
/// one raises an error rather than give no rows.
#[test]
fn an_xml_probe_is_refused() {
    let index = index(&[MONEY]);
    let probe = Probe::Xml(Box::new(XmlProbe { queries: Vec::new(), answered: false, lookups: Vec::new(), any: false }));
    assert_eq!(index.estimate(&probe), None);
    assert_eq!(index.probe_pages(&probe), None);
    let first = Arc::clone(&index).search(&probe, KeyOrder::Ascending).next();
    assert_eq!(first.map(|e| e.map(|_| ()).map_err(|e| e.sqlcode())), Some(Err(-900_i32)));
}
