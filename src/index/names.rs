//! The names of the built-in methods the rest of the database names.

/// The name of `BTreeMethod`, which also enforces UNIQUE constraints unless told otherwise.
pub const BTREE_METHOD: &str = "btree";
/// The name of `HashMethod`.
pub const HASH_METHOD: &str = "hash";

/// The name of `RTreeMethod`, for Cartesian point and rectangle keys and `GEOMETRY(srid)` columns.
pub const RTREE_METHOD: &str = "rtree";

/// \[DESIGN\] (RULES.md D1570) The order a built-in method's index is cut
/// into morsels in, as EXPLAIN names it, none of a method that does not
/// cut its index. Each is an order of its entries that every member of a
/// replica group shares, whatever shape its copy has.
#[must_use]
pub fn cut_order(method: &str) -> Option<&'static str> {
    CUT_ORDERS.iter().find(|(name, _)| *name == method).map(|&(_, order)| order)
}

/// Each built-in method that cuts its index and the order it cuts in. A
/// hybrid index cuts a search of its text as its full-text part does.
const CUT_ORDERS: [(&str, &str); 13] = [
    (BTREE_METHOD, "key"),
    (HASH_METHOD, "hash"),
    (RTREE_METHOD, "centre"),
    (crate::index::fulltext::FULLTEXT_METHOD, "row"),
    (super::LABELS_METHOD, "row"),
    (super::REACHABILITY_METHOD, "key"),
    (super::ADJACENCY_METHOD, "key"),
    (super::JSON_METHOD, "document"),
    (super::XML_PATH_METHOD, "row"),
    (super::XML_VALUE_METHOD, "row"),
    (super::XML_PROPERTY_METHOD, "row"),
    (super::XML_PRIMARY_METHOD, "row"),
    (crate::index::HYBRID_METHOD, "row"),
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
    (crate::index::IVF_METHOD, "list"),
    (crate::index::hnsw::HNSW_METHOD, WALK_ORDER),
    (crate::index::diskann::DISKANN_METHOD, WALK_ORDER),
];
