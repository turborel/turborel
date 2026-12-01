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

/// Each built-in method that cuts its index and the order it cuts in.
const CUT_ORDERS: [(&str, &str); 3] = [(BTREE_METHOD, "key"), (HASH_METHOD, "hash"), (RTREE_METHOD, "centre")];
