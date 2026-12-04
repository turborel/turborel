//! Mutations of the hash index cover its streams holding a discarded
//! index, a row of a key inserted twice given once, its table's pages
//! split and merged, a key's entries kept in a tree past a page, and a
//! remove from a table not of rows holding each page once (RULES.md
//! R-TEST-9, D34, D2751).

use super::{Mutation, Package};

/// Each hash index mechanism broken alone, and the tests that fail.
pub const HASH: [Mutation; 10] = [
    Mutation {
        name: "hash-key-stream-owner",
        package: Package::Core,
        breaks: "a discarded hash index frees pages while its key-row stream reads them",
        file: "src/index/hash.rs",
        original: "let _rows_owner = &self;",
        replacement: "let _rows_owner = ();",
        integration: &[],
        unit: &["index::hash::tests::streams_retain_discarded_indexes_until_they_close"],
    },
    Mutation {
        name: "hash-search-stream-owner",
        package: Package::Core,
        breaks: "a discarded hash index frees pages while a search still reads them",
        file: "src/index/hash.rs",
        original: "let _entries_owner = &self;",
        replacement: "let _entries_owner = ();",
        integration: &["indexes::indexes_are_dropped"],
        unit: &["index::hash::tests::streams_retain_discarded_indexes_until_they_close"],
    },
    Mutation {
        name: "hash-key-twice",
        package: Package::Core,
        breaks: "a hash index gives a row of a key inserted twice twice",
        file: "src/index/hash.rs",
        original: "            if given.contains(&v)? {",
        replacement: "            if given.contains(&v)? && v.is_empty() {",
        integration: &[],
        unit: &["index::hash::tests::a_key_of_many_rows_is_read_a_page_at_a_time"],
    },
    Mutation {
        name: "hash-tail-kept",
        package: Package::Core,
        breaks: "a hash table appends to a page a split or merge rewrote",
        file: "src/engine/hash.rs",
        original: "            self.set_tail(b, 0);",
        replacement: "            drop(b);",
        integration: &[],
        unit: &[
            "engine::hash::tests::it_holds_what_a_model_holds",
            "engine::hash::tests::a_hot_keys_bucket_splits_and_merges_a_page_at_a_time",
        ],
    },
    Mutation {
        name: "hash-key-not-spilled",
        package: Package::Core,
        breaks: "a hash index's key of many rows keeps them in its chain, so a look up reads them all",
        file: "src/engine/hash.rs",
        original: "if grew && self.rows {",
        replacement: "if grew && !self.rows {",
        integration: &[],
        unit: &[
            "engine::hash::overflow::tests::a_hot_key_moves_to_its_tree",
            "engine::hash::overflow::tests::a_look_up_and_a_remove_compare_as_many_however_many_rows_share_a_key",
            "index::hash::tests::hot::a_look_up_and_a_remove_read_as_much_however_many_rows_share_a_key",
        ],
    },
    Mutation {
        name: "hash-tree-kept",
        package: Package::Core,
        breaks: "a hash index's key keeps its tree however few rows it holds",
        file: "src/engine/hash/overflow.rs",
        original: "let (mut values, mut n) = (Vec::new(), kept);",
        replacement: "let (mut values, mut n) = (Vec::new(), u64::MAX);",
        integration: &[],
        unit: &["engine::hash::overflow::tests::a_hot_key_moves_back_below_half_a_page"],
    },
    Mutation {
        name: "hash-tree-not-sought",
        package: Package::Core,
        breaks: "a hash index's look up of a row finds none in its key's tree",
        file: "src/engine/hash/values.rs",
        original: "Ok((self.tree(meta)?.get(value)?.is_some(), compared.saturating_add(1)))",
        replacement: "Ok((self.tree(meta)?.get(value)?.is_none(), compared.saturating_add(1)))",
        integration: &[],
        unit: &[
            "engine::hash::overflow::tests::a_hot_key_moves_to_its_tree",
            "index::hash::tests::hot::a_look_up_and_a_remove_read_as_much_however_many_rows_share_a_key",
        ],
    },
    Mutation {
        name: "hash-tree-count",
        package: Package::Core,
        breaks: "a remove from a key's tree takes a pair added many times twice",
        file: "src/engine/hash/overflow.rs",
        original: "n => Update::Put(n.saturating_sub(1).to_le_bytes().to_vec()),",
        replacement: "n => Update::Put(n.saturating_sub(2).to_le_bytes().to_vec()),",
        integration: &[],
        unit: &["engine::hash::overflow::tests::scans_and_keys_give_a_trees_entries"],
    },
    Mutation {
        name: "hash-scan-without-trees",
        package: Package::Core,
        breaks: "a scan of a hash table gives no entry of a key's tree",
        file: "src/engine/hash/scan.rs",
        original: "self.expanded(self.chain(self.head(b)?)?.1.into_iter().map(|(_, e)| e).collect())",
        replacement: "Ok(self.chain(self.head(b)?)?.1.into_iter().map(|(_, e)| e).collect())",
        integration: &[],
        unit: &[
            "engine::hash::overflow::tests::scans_and_keys_give_a_trees_entries",
            "index::hash::tests::hot::a_hot_key_mended_after_a_crash_holds_what_a_rebuild_holds",
        ],
    },
    Mutation {
        name: "hash-remove-held-twice",
        package: Package::Core,
        breaks: "a remove from a table not of rows reads the page of the entry and then holds it again for writing",
        file: "src/engine/hash/overflow.rs",
        original: "return self.take_first((key, value), h, head);",
        replacement: "drop((key, value, h, head));",
        integration: &[],
        unit: &["engine::hash::tests::a_remove_holds_each_page_once"],
    },
];
