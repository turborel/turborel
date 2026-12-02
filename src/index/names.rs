//! The names of the built-in methods the rest of the database names, and
//! the orders each cuts its index in.

use super::Probe;
use super::xml::Method;

/// The name of `BTreeMethod`, which also enforces UNIQUE constraints unless told otherwise.
pub const BTREE_METHOD: &str = "btree";
/// The name of `HashMethod`.
pub const HASH_METHOD: &str = "hash";

/// The name of `RTreeMethod`, for Cartesian point and rectangle keys and `GEOMETRY(srid)` columns.
pub const RTREE_METHOD: &str = "rtree";

/// \[DESIGN\] (RULES.md D1570) The order a built-in method's index is cut
/// into morsels in when it is asked `probe`, as EXPLAIN names it, none of
/// a probe the method never cuts. Each order is one of its entries that
/// every member of a replica group shares, whatever shape its copy has.
/// It is decided by the method and the kind of probe alone, by the same
/// test the method's `Index::cuts` and `Index::ranges_at` make, so a probe
/// it says is cut is never refused for its kind when the read runs. A cut
/// its index's data or a value refuses is the run's, which then reads the
/// part whole. A plug-in's method cuts nothing.
#[must_use]
pub fn scan_cut_order(method: &str, probe: &Probe) -> Option<&'static str> {
    CUT_ORDERS.iter().find(|(name, ..)| *name == method).and_then(|&(_, order, cuts)| cuts(probe).then_some(order))
}

/// A method's test of whether it cuts a probe.
type CutsProbe = fn(&Probe) -> bool;

/// Each built-in method that cuts its index, the order it cuts in, and
/// the test of whether it cuts a probe, its own (RULES.md D1570). A
/// hybrid index cuts a search of its text as its full-text part does.
const CUT_ORDERS: [(&str, &str, CutsProbe); 13] = [
    (BTREE_METHOD, "key", super::blink::cut_probe),
    (HASH_METHOD, "hash", super::hash::cut_probe),
    // The planner asks an R-tree a function's call only of a geometry key
    // (`supports_predicate`), so every call planned is a geometry index's.
    (RTREE_METHOD, "centre", |probe| super::rtree::cut_probe(true, probe)),
    (crate::index::fulltext::FULLTEXT_METHOD, "row", super::fulltext::cut_probe),
    (super::LABELS_METHOD, "row", super::tree_cut::every_entry),
    (super::REACHABILITY_METHOD, "key", super::tree_cut::every_entry),
    (super::ADJACENCY_METHOD, "key", super::adjacency::cut_probe),
    (super::JSON_METHOD, "document", super::json::cut_probe),
    (super::XML_PATH_METHOD, "row", |probe| super::xml::cut_probe(Method::Path, probe)),
    (super::XML_VALUE_METHOD, "row", |probe| super::xml::cut_probe(Method::Value, probe)),
    (super::XML_PROPERTY_METHOD, "row", |probe| super::xml::cut_probe(Method::Property, probe)),
    (super::XML_PRIMARY_METHOD, "row", |probe| super::xml::cut_probe(Method::Primary, probe)),
    (super::HYBRID_METHOD, "row", super::vector::hybrid::cut_probe),
];

/// \[DESIGN\] (RULES.md D1579) The order a built-in method cuts a nearest
/// read's search in, as EXPLAIN names it, none of a method whose nearest
/// reads stay whole (`Index::nearest_cuts`).
#[must_use]
pub fn nearest_cut_order(method: &str) -> Option<&'static str> {
    NEAREST_CUT_ORDERS.iter().find(|(name, _)| *name == method).map(|&(_, order)| order)
}

/// \[DESIGN\] (RULES.md D1582) The order the index `desc` cuts a nearest
/// read of its key's column `position` in. A hybrid index's read is its
/// part's, the full-text part's of its text and the vector part's of its
/// embedding, each cut as an index of the part's method is.
#[must_use]
pub fn nearest_cut_of(desc: &crate::catalog::IndexDesc, position: usize) -> Option<&'static str> {
    if desc.method != crate::index::HYBRID_METHOD {
        return nearest_cut_order(&desc.method);
    }
    if position == 0 {
        nearest_cut_order(crate::index::FULLTEXT_METHOD)
    } else {
        nearest_cut_order(&crate::index::vector::hybrid::vector_part(desc).0)
    }
}

/// \[DESIGN\] (RULES.md D1584) The order a graph's nearest read is cut in,
/// by the rows of the candidates its whole walk gives, each part walking
/// it whole (`index/shares.rs`).
pub const WALK_ORDER: &str = "row after the whole walk";

/// Each built-in method that cuts its nearest reads and the order it cuts
/// them in.
const NEAREST_CUT_ORDERS: [(&str, &str); 5] = [
    (crate::index::sparse::SPARSE_METHOD, "row"),
    (crate::index::fulltext::FULLTEXT_METHOD, "row"),
    (crate::index::IVF_METHOD, ROUNDS_CUT),
    (crate::index::hnsw::HNSW_METHOD, WALK_ORDER),
    (crate::index::diskann::DISKANN_METHOD, WALK_ORDER),
];

/// \[DESIGN\] (RULES.md D1580) The order IVF cuts its nearest reads in, its
/// lists, which it searches the k nearest of in rounds of them.
pub const ROUNDS_CUT: &str = "list";
