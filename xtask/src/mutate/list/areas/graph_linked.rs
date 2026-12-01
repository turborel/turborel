//! The mutations of a graph index's links, logged and applied by every
//! copy (RULES.md D1584). Each change of an HNSW or DiskANN graph is pushed
//! as a delta under the lock of what it changed, logged as a record after
//! the index's definition, and applied in order by the copies following,
//! by recovery and by a restore, which pass over what they hold and refuse
//! a gap. A run of the whole graph is taken whatever a copy held.

use super::super::{Mutation, Package};

/// The test of two followers holding the primary's graph.
const FOLLOWERS: &str = "standby::linked::two_followers_hold_the_primarys_graph";
/// The HNSW test of a copy of four threads' inserts.
const HNSW_FOUR: &str = "engine::hnsw::tests::linked::a_copy_applying_the_runs_holds_the_graph_of_four_threads";
/// The HNSW test of a copy of one thread's inserts.
const HNSW_ONE: &str = "engine::hnsw::tests::linked::a_copy_applying_the_runs_holds_the_graph_of_one_thread";
/// The HNSW test of a whole load and an image written partway.
const HNSW_LOAD: &str = "engine::hnsw::tests::linked::a_load_and_an_image_written_partway_reach_a_copy";
/// The HNSW test of runs applied once and never past a gap.
const HNSW_GAP: &str = "engine::hnsw::tests::linked::runs_are_applied_once_and_never_past_a_gap";
/// The DiskANN test of a copy of four threads' inserts.
const DISKANN_FOUR: &str = "engine::diskann::tests::linked::a_copy_applying_the_runs_holds_the_graph_of_four_threads";
/// The DiskANN test of runs applied once and never past a gap.
const DISKANN_GAP: &str = "engine::diskann::tests::linked::runs_are_applied_once_and_never_past_a_gap";
/// The test of a run cut into records.
const PIECES: &str = "db::linked::tests::a_run_is_cut_in_pieces_of_held_bytes";

/// Each mechanism taken away, which its test must then fail.
pub const GRAPH_LINKED: [Mutation; 9] = [
    Mutation {
        name: "hnsw-added-delta-dropped",
        package: Package::Core,
        breaks: "a back edge added to a list is never pushed as a delta",
        file: "src/engine/hnsw/insert.rs",
        original: "                    p.push(&linked::added((e, *at, id)));",
        replacement: "                    let _ = (p, e, *at, id);",
        integration: &[FOLLOWERS],
        unit: &[HNSW_ONE, HNSW_FOUR],
    },
    Mutation {
        name: "hnsw-new-list-dropped",
        package: Package::Core,
        breaks: "a new node's own list is never pushed as a delta",
        file: "src/engine/hnsw/insert.rs",
        original: "                    p.push(&linked::list(self, id, *at));",
        replacement: "                    let _ = (p, id, *at);",
        integration: &[FOLLOWERS],
        unit: &[HNSW_ONE, HNSW_FOUR],
    },
    Mutation {
        name: "hnsw-whole-run-skipped",
        package: Package::Core,
        breaks: "a run of the whole graph is passed over as far as the copy's own count",
        file: "src/engine/hnsw/linked.rs",
        original: "        let seq = if whole { first.saturating_sub(1) } else { inner.seq.load(Acquire) };",
        replacement: "        let seq = if whole && first == 0 { first.saturating_sub(1) } else { inner.seq.load(Acquire) };",
        integration: &[],
        unit: &[HNSW_LOAD],
    },
    Mutation {
        name: "hnsw-gap-taken",
        package: Package::Core,
        breaks: "a run past a gap in the count is applied",
        file: "src/engine/hnsw/linked.rs",
        original: "        if first > seq.saturating_add(1) {",
        replacement: "        if first > seq.saturating_add(u64::MAX) {",
        integration: &[],
        unit: &[HNSW_GAP],
    },
    Mutation {
        name: "diskann-links-dropped",
        package: Package::Core,
        breaks: "a node's changed links are never pushed as a delta",
        file: "src/engine/diskann/store.rs",
        original: "            self.inner.deltas.push(&delta);",
        replacement: "            let _ = delta;",
        integration: &[FOLLOWERS],
        unit: &[DISKANN_FOUR],
    },
    Mutation {
        name: "diskann-gap-taken",
        package: Package::Core,
        breaks: "a run past a gap in the count is applied",
        file: "src/engine/diskann/linked.rs",
        original: "        if first > seq.saturating_add(1) {",
        replacement: "        if first > seq.saturating_add(u64::MAX) {",
        integration: &[],
        unit: &[DISKANN_GAP],
    },
    Mutation {
        name: "linked-built-unlinked",
        package: Package::Core,
        breaks: "an index built is never linked to the log",
        file: "src/db/indexes.rs",
        original: "            st.link_built(&spec.name)",
        replacement: "            Ok(())",
        integration: &[FOLLOWERS],
        unit: &[],
    },
    Mutation {
        name: "linked-replay-skipped",
        package: Package::Core,
        breaks: "a record of an index's links is replayed as nothing",
        file: "src/db/recovery.rs",
        original: "                self.apply_linked(index, *first, deltas)?;",
        replacement: "                let _ = (index, first, deltas);",
        integration: &[FOLLOWERS],
        unit: &[],
    },
    Mutation {
        name: "linked-piece-of-two",
        package: Package::Core,
        breaks: "a delta longer than a record's bytes shares its record",
        file: "src/db/linked.rs",
        original: "        if n > 0 && used > HELD_BYTES {",
        replacement: "        if n > 1 && used > HELD_BYTES {",
        integration: &[],
        unit: &[PIECES],
    },
];
