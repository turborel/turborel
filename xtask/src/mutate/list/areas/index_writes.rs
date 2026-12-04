//! The mutations of the index writes and look ups kept as cheap as their
//! work (RULES.md D2900 to D2909) cover a hash table's chain told from its
//! slots whether a key of it may pass a page.

use super::super::{Mutation, Package};

/// Each mechanism broken alone, and the tests that fail.
pub const INDEX_WRITES: [Mutation; 1] = [Mutation {
    name: "hash-chain-bound-widest-page",
    package: Package::Core,
    breaks: "a hash table's chain is bounded by its widest page alone, so a key over two pages is never found past one",
    file: "src/engine/hash/overflow.rs",
    original: "bound = bound.saturating_add(bucket::widest(&page)?);",
    replacement: "bound = bound.max(bucket::widest(&page)?);",
    integration: &[],
    unit: &[
        "engine::hash::overflow::tests::a_chain_tells_from_its_slots_whether_a_key_outgrew_a_page",
        "engine::hash::overflow::tests::a_look_up_and_a_remove_compare_as_many_however_many_rows_share_a_key",
    ],
}];
