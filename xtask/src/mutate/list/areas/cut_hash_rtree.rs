//! The mutations of a hash index and an R-tree cut into parts (RULES.md
//! R-TEST-9, D1572, D1573). A hash index is ordered by its keys' hashes
//! reversed, a part reads the buckets of its run and both halves of one
//! split, and keeps only the entries of its run and rows. An R-tree is cut
//! in stripes by its entries' centres, a part keeping only its stripe's
//! entries and reading only the branches that may hold them, a striped
//! leaf read as a plain one (D2894). Cuts not ascending, and the order of a
//! negative x, are kept.

use super::super::{Mutation, Package};

/// The engine's test of a hash table's parts.
const TABLE_PARTS: &str = "engine::hash::tests::parts_by_reversed_hash_hold_each_entry_once";
/// The hash index's test of copies cut alike.
const HASH_ALIKE: &str = "index::hash::tests::cut::every_entry_and_a_key_are_cut_alike_on_copies_of_other_shapes";
/// The hash index's test of its bounds and refusals.
const HASH_BOUNDS: &str = "index::hash::tests::cut::small_or_empty_finds_are_one_part_and_bad_cuts_or_calls_cut_nothing";
/// The R-tree's test of stripes held and branches met.
const STRIPES: &str = "engine::rtree::stripe::tests::stripes_hold_and_meet_mcdc";
/// The R-tree index's test of copies cut alike.
const RTREE_ALIKE: &str = "index::rtree::tests::cut::numeric_keys_are_cut_alike_on_copies_split_otherwise";
/// The test of both read in morsels against them read whole.
const MORSELS: &str = "parts::cut_hash_rtree::hash_and_rtree_reads_in_morsels_give_the_rows_read_whole";

/// Each mechanism of the two cuts taken away, which its test must then fail.
pub const CUT_HASH_RTREE: [Mutation; 13] = [
    Mutation {
        name: "hash-cut-unreversed",
        package: Package::Core,
        breaks: "a hash index is ordered by its hashes as they are, so a bucket is no run of the order and a part misses entries",
        file: "src/engine/hash/cut.rs",
        original: "    h.reverse_bits()",
        replacement: "    h",
        integration: &[],
        unit: &[TABLE_PARTS, HASH_ALIKE],
    },
    Mutation {
        name: "hash-part-keeps-bucket",
        package: Package::Core,
        breaks: "a hash table's part keeps every entry of the buckets it reads, so an entry is in two parts",
        file: "src/engine/hash/cut.rs",
        original: "            if (from..=to).contains(&r) {",
        replacement: "            if true {",
        integration: &[],
        unit: &[TABLE_PARTS],
    },
    Mutation {
        name: "hash-part-skips-split",
        package: Package::Core,
        breaks: "a hash table's part reads a split bucket's lower half alone, missing the entries moved to its upper",
        file: "src/engine/hash/cut.rs",
        original: "        if b < shape.split {",
        replacement: "        if b < shape.split && false {",
        integration: &[],
        unit: &[TABLE_PARTS],
    },
    Mutation {
        name: "hash-lower-bound-included",
        package: Package::Core,
        breaks: "a hash index's part holds the entry at the cut before it, so that entry is in two parts",
        file: "src/index/hash/cut.rs",
        original: "    low.is_none_or(|l| place > l) && high.is_none_or(|h| place <= h)",
        replacement: "    low.is_none_or(|l| place >= l) && high.is_none_or(|h| place <= h)",
        integration: &[],
        unit: &["index::hash::cut::tests::a_place_is_of_its_part_mcdc"],
    },
    Mutation {
        name: "hash-key-rows-whole",
        package: Package::Core,
        breaks: "each part of a key's probe keeps every row of the key, so the rows are given as many times as there are parts",
        file: "src/index/hash/cut.rs",
        original: "Ok(row) => holds(bounds, (hash, row)).then(",
        replacement: "Ok(row) => true.then(",
        integration: &[MORSELS],
        unit: &[HASH_ALIKE],
    },
    Mutation {
        name: "hash-cuts-repeated",
        package: Package::Core,
        breaks: "a hash index takes a cut given twice, making a part of nothing the asking node did not make",
        file: "src/index/hash/cut.rs",
        original: "    if places.windows(2).any(|pair| pair.first() >= pair.last()) {",
        replacement: "    if places.windows(2).any(|pair| pair.first() > pair.last()) {",
        integration: &[],
        unit: &[HASH_BOUNDS],
    },
    Mutation {
        name: "stripe-lower-included",
        package: Package::Core,
        breaks: "a stripe holds the entries whose centre is its lower x, so they are in two stripes",
        file: "src/engine/rtree/stripe.rs",
        original: "        self.above.is_none_or(|a| x > a) && self.upto.is_none_or(|u| x <= u)",
        replacement: "        self.above.is_none_or(|a| x >= a) && self.upto.is_none_or(|u| x <= u)",
        integration: &[],
        unit: &[STRIPES, RTREE_ALIKE],
    },
    Mutation {
        name: "stripe-prunes-a-centre",
        package: Package::Core,
        breaks: "a stripe skips a branch whose lower x is its upper x, missing the entry of its centre there",
        file: "src/engine/rtree/stripe.rs",
        original: "        let past = self.upto.is_some_and(|u| centre(lower, lower) > u);",
        replacement: "        let past = self.upto.is_some_and(|u| centre(lower, lower) >= u);",
        integration: &[],
        unit: &[STRIPES],
    },
    Mutation {
        name: "stripe-reads-below",
        package: Package::Core,
        breaks: "a stripe reads a branch whose every centre is at or below its lower x, which holds none of it",
        file: "src/engine/rtree/stripe.rs",
        original: "        let below = self.above.is_some_and(|a| centre(upper, upper) <= a);",
        replacement: "        let below = self.above.is_some_and(|a| centre(upper, upper) < a);",
        integration: &[],
        unit: &[STRIPES],
    },
    Mutation {
        name: "stripe-scan-whole",
        package: Package::Core,
        breaks: "a striped scan gives every entry it reads, so each stripe holds entries of others",
        file: "src/engine/rtree/scan.rs",
        original: "    window.is_none_or(|b| b.intersects(bounds)) && stripe.is_none_or(|s| s.holds(bounds))\n",
        replacement: "    window.is_none_or(|b| b.intersects(bounds))\n",
        integration: &[MORSELS],
        unit: &[RTREE_ALIKE],
    },
    Mutation {
        name: "stripe-scan-plain",
        package: Package::Core,
        breaks: "a striped tree's leaf of no overflow rows is read as a plain one, its entries tested against the window alone",
        file: "src/engine/rtree/scan.rs",
        original: "(0, !overflowing && self.walk.tree.stripe().is_none())",
        replacement: "(0, !overflowing)",
        integration: &[MORSELS],
        unit: &[RTREE_ALIKE],
    },
    Mutation {
        name: "stripe-cut-negative",
        package: Package::Core,
        breaks: "a negative x's cut keeps its bits, so cuts below zero order backwards",
        file: "src/index/rtree/cut.rs",
        original: "    let ordered = if bits & SIGN == 0 { bits | SIGN } else { !bits };",
        replacement: "    let ordered = if bits & SIGN == 0 { bits | SIGN } else { bits };",
        integration: &[],
        unit: &["index::rtree::cut::tests::cut_bytes_keep_the_order_of_their_numbers"],
    },
    Mutation {
        name: "hash-part-reads-markers",
        package: Package::Core,
        breaks: "a hash table's part gives a key's marker as an entry, not the rows of the tree it names",
        file: "src/engine/hash/cut.rs",
        original: "                out.extend(self.expanded(vec![entry])?.into_iter().map(|(k, v)| (r, k, v)));",
        replacement: "                out.extend(std::iter::once(entry).map(|(k, v)| (r, k, v)));",
        integration: &[],
        unit: &[HASH_ALIKE, HASH_BOUNDS],
    },
];
