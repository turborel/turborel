//! The mutations of work kept as cheap as it was before features grew
//! around it (RULES.md D2900 to D2909) cover a hash table's chain told from
//! its slots whether a key of it may pass a page, and a sampled statement
//! reading the CPU clock in its first spans alone, and a full-text block
//! rewritten from its bytes in place.

use super::super::{Mutation, Package};

/// Each mechanism broken alone, and the tests that fail.
pub const KEPT_COSTS: [Mutation; 3] = [
    Mutation {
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
    },
    Mutation {
        name: "cpu-clock-every-span",
        package: Package::Core,
        breaks: "a sampled statement reads the CPU clock at every span of its work, twice a fetch",
        file: "src/db/slow.rs",
        original: "let reads = self.cpu.is_some() && self.spans.0 > 0;",
        replacement: "let reads = self.cpu.is_some();",
        integration: &[],
        unit: &["db::slow::tests::a_sampled_run_reads_the_clock_in_its_first_parts_alone"],
    },
    Mutation {
        name: "fulltext-block-room-once",
        package: Package::Core,
        breaks: "a full-text block encoded once is written whole though past its room",
        file: "src/index/fulltext/block.rs",
        original: "let left = if let Some(bytes) = whole.filter(|bytes| bytes.len() <= room) {",
        replacement: "let left = if let Some(bytes) = whole.filter(|bytes| bytes.len() <= room.saturating_mul(2)) {",
        integration: &[],
        unit: &["index::fulltext::tests::blocks::a_block_is_rewritten_from_its_bytes_in_place"],
    },
];
