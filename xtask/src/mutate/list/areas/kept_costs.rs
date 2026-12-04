//! The mutations of work kept as cheap as it was before features grew
//! around it (RULES.md D2900 to D2909) cover a hash table's chain told from
//! its slots whether a key of it may pass a page, and a sampled statement
//! reading the CPU clock in its first spans alone, and a full-text block
//! rewritten from its bytes in place, and an HNSW node's vector shared by a
//! widened copy, and a B-link tree's value read where it lies, and a hash
//! table's tree scan boxed, and a B-link range's bound with room for an
//! entry's key.

use super::super::{Mutation, Package};

/// Each mechanism broken alone, and the tests that fail.
pub const KEPT_COSTS: [Mutation; 7] = [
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
    Mutation {
        name: "hnsw-vector-copied-not-shared",
        package: Package::Core,
        breaks: "a widened copy of an HNSW graph's arrays copies each node's vector instead of sharing it",
        file: "src/engine/hnsw/nodes.rs",
        original: "let _first = to.set(Arc::clone(vector));",
        replacement: "let _first = to.set(Arc::from(&**vector));",
        integration: &[],
        unit: &["engine::hnsw::tests::arrays::a_nodes_vector_is_read_in_place_and_shared_by_a_copy"],
    },
    Mutation {
        name: "tree-value-read-in-place-lost",
        package: Package::Core,
        breaks: "a B-link tree's value read where it lies is never handed to its reader",
        file: "src/engine/tree/write.rs",
        original: "Ok(at) => leaf.value(at).and_then(read).map(Some),",
        replacement: "Ok(at) => leaf.value(at).and_then(read).map(|_| None),",
        integration: &[],
        unit: &["engine::tree::tests::read_in_place::a_value_is_read_where_it_lies_as_get_gives_it"],
    },
    Mutation {
        name: "hash-tree-scan-not-boxed",
        package: Package::Core,
        breaks: "a hash table's reader of a key's values holds its tree's scan in place, as large as the scan",
        file: "src/engine/hash/values.rs",
        original: "type TreeScan = Box<Scan<Arc<BLinkTree>>>;",
        replacement: "type TreeScan = Scan<Arc<BLinkTree>>;",
        integration: &[],
        unit: &["engine::hash::values::tests::a_keys_values_hold_its_trees_scan_boxed"],
    },
    Mutation {
        name: "blink-bound-without-row-room",
        package: Package::Core,
        breaks: "a B-link index's range is bounded below by a key with no room for an entry's row id",
        file: "src/index/blink.rs",
        original: "values.saturating_mul(KEY_VALUE_ROOM).saturating_add(ROW_ID).saturating_add(1)",
        replacement: "values.saturating_mul(KEY_VALUE_ROOM)",
        integration: &[],
        unit: &["index::blink::tests::cut::a_ranges_lower_bound_has_room_for_an_entrys_key"],
    },
];
