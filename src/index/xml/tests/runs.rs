//! A test of an XML index filled by rows in order, its leaves filled
//! (RULES.md D31, D106, R-TEST-1).

use std::fmt::Write;
use std::ops::Bound;
use std::sync::Arc;

use super::{document, index};
use crate::engine::tree::{BLinkTree, Direction};
use crate::engine::{MEMORY_POOL_BYTES, MemoryPages};
use crate::index::xml::{Method, XmlIndex, XmlMethod, keys};
use crate::index::{Index, Key};
use crate::memory::MemoryBudget;

/// How many rows are added, as many as a build of a table that size
/// adds in order.
const ROWS: u64 = 20_000;

/// Verifies: [DESIGN] RULES.md D31, D106. An index keyed by row first, of
/// `xml_property` or `xml_primary`, given 20,000 documents by rows in
/// order, writes each one's entries as one run past the end of its
/// tree's rightmost leaf, so its leaves fill. Each document has five or
/// six nodes of two entries each, and a leaf holds many documents'
/// entries, so the tree splits fewer than once for every four rows. Written in the
/// order they are made, a node's two entries, its string value's and its
/// number value's, came out of key order and each node split a leaf.
#[test]
fn rows_added_in_order_fill_their_leaves() {
    for method in [Method::Property, Method::Primary] {
        let index = index(method);
        for row in 0..ROWS {
            let gift = if row % 7 == 0 { "<gift/>" } else { "" };
            let text = format!("<order k=\"{row}\"><item price=\"{}\">{gift}<name>n{}</name></item></order>", row % 50, row % 4);
            index.insert(Key(vec![document(&text)]), row).unwrap();
        }
        let splits = index.tree.counts().splits;
        assert!(splits.saturating_mul(4) <= ROWS, "{method:?}: {splits} splits of {ROWS} rows");
    }
}

/// The entries `index` holds.
fn entries(index: &XmlIndex) -> usize {
    let (from, to) = ([keys::ENTRIES], [keys::ENTRIES.saturating_add(1)]);
    index.tree.scan(Bound::Included(&from[..]), Bound::Excluded(&to[..]), Direction::Forward).count()
}

/// Verifies: [DESIGN] RULES.md D106, R-ERR-5. A value whose entries run
/// out of memory part way, as its tree is given pages of a budget that
/// runs out, is refused, and the entries written of it before are taken
/// back. Each value has 82 nodes, so the tree runs out while a value is
/// written, and the index then holds what it held before it.
#[test]
fn a_value_out_of_memory_leaves_no_entries() {
    let budget = MemoryBudget::new(MEMORY_POOL_BYTES.saturating_add(1 << 20));
    let pages = MemoryPages::new(MEMORY_POOL_BYTES);
    pages.use_budget(budget);
    let (pool, file) = pages.file("the test's pool").unwrap();
    let index = Arc::new(XmlMethod::in_memory(Method::Property).made(BLinkTree::create(pool, file).unwrap()));
    for row in 0..ROWS {
        let mut items = String::new();
        for i in 0_u32..40 {
            write!(items, "<item price=\"{row}{i}\">v{row}</item>").unwrap();
        }
        let text = format!("<order k=\"{row}\">{items}</order>");
        let before = entries(&index);
        if index.insert(Key(vec![document(&text)]), row).is_err() {
            assert_eq!(entries(&index), before, "row {row}");
            return;
        }
    }
    panic!("{ROWS} rows fit the budget");
}
