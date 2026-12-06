//! The mutations of the copies of tree nodes (RULES.md R-TEST-9, D3705 to
//! D3707) cover a node copied only at its second read unchanged, a copy's
//! bytes kept once by the pool for every thread at one stamp, and a read
//! by key that reads in place the nodes it keeps no copy of.

use super::super::{Mutation, Package};

/// The ghosts' file.
const ADMITTED: &str = "src/engine/tree/inner/admitted.rs";
/// The pool's copies' file.
const COPIES: &str = "src/disk/buffer/copies.rs";
/// The inner nodes' copies' file.
const INNER: &str = "src/engine/tree/inner.rs";
/// The tests of which nodes are copied.
const SECOND: &str = "engine::tree::tests::admitted::an_inner_node_is_copied_at_its_second_read_unchanged";
const WALK: &str = "engine::tree::tests::admitted::a_walk_reads_the_nodes_it_has_no_copy_of_in_place";
const ONE_BUFFER: &str = "disk::buffer::copies::tests::copies_at_one_stamp_are_one_buffer";

/// The page copies' mutations, in the order they run.
pub const PAGE_COPIES: [Mutation; 8] = [
    Mutation {
        name: "page-copies-first-read",
        package: Package::Core,
        breaks: "an inner node is copied at its first latched read, so every node a descent reads is copied whole",
        file: ADMITTED,
        original: "        if *slot == Some((file, id, stamp)) {\n",
        replacement: "        if slot.is_none() || *slot == Some((file, id, stamp)) {\n",
        integration: &[],
        unit: &[SECOND],
    },
    Mutation {
        name: "page-copies-written-between",
        package: Package::Core,
        breaks: "an inner node written between two reads is copied at the second, as if it were read unchanged",
        file: ADMITTED,
        original: "        if *slot == Some((file, id, stamp)) {\n",
        replacement: "        if slot.is_some_and(|(f, i, _)| (f, i) == (file, id)) {\n",
        integration: &[],
        unit: &[SECOND],
    },
    Mutation {
        name: "page-copies-never-shared",
        package: Package::Core,
        breaks: "the pool never finds the copy it keeps of a page at a stamp, so every thread copies the page again",
        file: COPIES,
        original: "find(|copy| copy.key == key && copy.stamp == stamp)",
        replacement: "find(|copy| copy.key == key && copy.stamp != copy.stamp)",
        integration: &[],
        unit: &[ONE_BUFFER, "engine::tree::tests::admitted::threads_copying_a_node_at_one_stamp_share_its_bytes"],
    },
    Mutation {
        name: "page-copies-any-stamp",
        package: Package::Core,
        breaks: "the pool hands a copy of a page made before a write as the copy at the stamp after it",
        file: COPIES,
        original: "find(|copy| copy.key == key && copy.stamp == stamp)",
        replacement: "find(|copy| copy.key == key)",
        integration: &[],
        unit: &[ONE_BUFFER, "engine::tree::tests::admitted::threads_copying_a_node_at_one_stamp_share_its_bytes"],
    },
    Mutation {
        name: "page-copies-stale-kept",
        package: Package::Core,
        breaks: "a copy no longer current keeps its way in a full set and a current one gives way",
        file: COPIES,
        original: "position(|old| old.key == key || !current(old))",
        replacement: "position(|old| old.key == key)",
        integration: &[],
        unit: &["disk::buffer::copies::tests::a_stale_copy_gives_way_first_and_the_copies_are_bounded"],
    },
    Mutation {
        name: "page-copies-uncapped",
        package: Package::Core,
        breaks: "a pool keeps copies past a sixteenth of its frames, more than its budget holds for them",
        file: COPIES,
        original: "|n: usize| (n < self.most).then(|| n.saturating_add(1))",
        replacement: "|n: usize| (n < usize::MAX).then(|| n.saturating_add(1))",
        integration: &[],
        unit: &["disk::buffer::copies::tests::copies_are_charged_to_the_budget_at_their_most"],
    },
    Mutation {
        name: "page-copies-walk-gives-up",
        package: Package::Core,
        breaks: "a read by key gives up at the first node below the root it keeps no copy of, rather than reading it in place",
        file: INNER,
        original: "        let Some(found) = child_in(&page, key) else { return Ok(None) };\n",
        replacement: "        let Some(found) = child_in(&page, key).filter(|_| false) else { return Ok(None) };\n",
        integration: &[],
        unit: &[WALK],
    },
    Mutation {
        name: "page-copies-walk-unnoted",
        package: Package::Core,
        breaks: "a node a read by key reads in place never counts toward its copy",
        file: INNER,
        original: "        let again = admitted::again((self.file, id, stamp), hash);\n        if again && let Ok(node)",
        replacement: "        let again = admitted::again((self.file, id, stamp), hash) && false;\n        if again && let Ok(node)",
        integration: &[],
        unit: &[WALK],
    },
];
