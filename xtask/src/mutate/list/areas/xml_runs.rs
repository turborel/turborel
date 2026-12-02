//! The mutations of an XML index's entries written in key order (RULES.md
//! R-TEST-9, D31, D106) cover a value's entries sorted before they are
//! written, and those written taken back when a later one fails.

use super::super::{Mutation, Package};

/// The file that writes a value's entries.
const DOCUMENTS: &str = "src/index/xml/documents.rs";

/// Mechanisms of an XML index's writes whose removal must fail their tests.
pub const XML_RUNS: [Mutation; 2] = [
    Mutation {
        name: "xml-index-entries-unsorted",
        package: Package::Core,
        breaks: "a value's entries are written as its nodes give them, so an index keyed by row first splits a leaf for each node (RULES.md D31, D106)",
        file: DOCUMENTS,
        original: "        entries.sort_unstable();",
        replacement: "        entries.shrink_to_fit();",
        integration: &[],
        unit: &["index::xml::tests::runs::rows_added_in_order_fill_their_leaves"],
    },
    Mutation {
        name: "xml-index-failed-value-kept",
        package: Package::Core,
        breaks: "the entries of a value written before one fails are kept (RULES.md D106)",
        file: DOCUMENTS,
        original: "            let _ = self.bump(key, Change::TakeBack);",
        replacement: "            let _ = key;",
        integration: &[],
        unit: &["index::xml::tests::runs::a_value_out_of_memory_leaves_no_entries"],
    },
];
