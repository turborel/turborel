//! The mutations of reads near the last (RULES.md R-TEST-9) cover what
//! lets a remembered leaf answer, and the entry after the last tried
//! first; and of what lets a probe go unpriced.

use super::{Mutation, Package};

/// The mutations of reads near the last and point paths, in the order they
/// run.
pub const NEAR: [Mutation; 5] = [
    Mutation {
        name: "near-stamp",
        package: Package::Core,
        breaks: "a read near the last takes a leaf freed and made another tree's, and answers with that tree's row",
        file: "src/engine/tree/near.rs",
        original: "near.leaf.filter(|&(_, at)| at == stamp && near.misses < MOST_MISSES)",
        replacement: "near.leaf.filter(|&(_, at)| at <= stamp && near.misses < MOST_MISSES)",
        integration: &[],
        unit: &["engine::tree::tests::a_near_read_trusts_no_leaf_retired"],
    },
    Mutation {
        name: "near-first-key",
        package: Package::Core,
        breaks: "a read near the last finds a key below a leaf's first absent, though the leaf left of it holds it",
        file: "src/engine/tree/near.rs",
        original: " && node.key(0)?.cmp_bytes(key) != Ordering::Greater)",
        replacement: " && (node.key(0)?.cmp_bytes(key) != Ordering::Greater || !key.is_empty()))",
        integration: &[],
        unit: &["engine::tree::tests::a_near_read_says_what_a_get_says"],
    },
    Mutation {
        name: "near-after-unchecked",
        package: Package::Core,
        breaks: "a read near the last takes the entry after the last found without its key compared, so it gives another key's row",
        file: "src/engine/tree/near.rs",
        original: "Some(next) => leaf.key(next)?.is(key).then_some(next),",
        replacement: "Some(next) => leaf.key(next).is_ok().then_some(next),",
        integration: &[],
        unit: &["engine::tree::tests::a_near_read_tries_the_entry_after_the_last"],
    },
    Mutation {
        name: "node-key-value",
        package: Package::Core,
        breaks: "a leaf entry's key is read from where its length is kept, so every search goes astray",
        file: "src/engine/tree/node.rs",
        original: "        Some((self.front.get(start..end)?, end))",
        replacement: "        Some((self.front.get(at..end.checked_sub(LEN)?)?, end))",
        integration: &[],
        unit: &["engine::tree::tests::a_near_read_says_what_a_get_says"],
    },
    Mutation {
        name: "point-unique",
        package: Package::Core,
        breaks: "an index that is not unique is taken for a point path and goes unpriced, so it is chosen for a key every row has",
        file: "src/physical/access.rs",
        original: "    ix.unique && !ix.is_collated()",
        replacement: "    !ix.is_collated()",
        integration: &["point_plans::a_key_that_is_not_unique_is_still_priced"],
        unit: &[],
    },
];
