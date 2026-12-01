//! The mutations of an index filled in parallel (RULES.md R-TEST-9, D1520
//! to D1529) cover the split of a table's versions, a b-tree's sorted load
//! beside writers, the first part to fail, the statement's cancel, a
//! global index's partitions, the degree, the event telling a build, an
//! ordered part's spill, a document read ahead of its add, the invariants
//! a test reads of each approximate index's structure, and a DiskANN
//! whole load's passes in batches (D1569).

use super::super::{Mutation, Package};

/// Every built-in method built on many threads and on one.
const EACH: &str = "parallel_builds::each_method_builds_on_many_threads_the_index_it_builds_on_one";
/// Writers beside a build on many threads.
const BESIDE: &str = "parallel_builds::beside::writers_beside_a_build_in_parallel_lose_no_entry";
/// Each index rebuilt by recovery on many threads and on one.
const RECOVERED: &str = "parallel_builds::recovered::recovery_rebuilds_each_index_in_parallel";

/// Mechanisms of a parallel fill whose removal must fail its tests.
pub const PARALLEL_BUILDS: [Mutation; 17] = [
    Mutation {
        name: "parallel-builds-pending",
        package: Package::Core,
        breaks: "the versions awaiting collection are no part of a fill, so a version a reader may still see has no entry (D1520)",
        file: "src/engine/rows/split/versions.rs",
        original: "let Some(at) = n.checked_sub(1) else { return self.pending() };",
        replacement: "let Some(at) = n.checked_sub(1) else { return Box::new(iter::empty()) };",
        integration: &[],
        unit: &["engine::rows::split::versions::tests::split_versions_are_the_serial_versions"],
    },
    Mutation {
        name: "parallel-builds-beside-count",
        package: Package::Core,
        breaks: "a b-tree loaded beside writers puts its count over theirs, so an entry a writer added is lost (D1521)",
        file: "src/index/blink/loaded.rs",
        original: "put_value_of(into, had.saturating_add(count), hint);",
        replacement: "put_value_of(into, count, hint);",
        integration: &["kept_entries::an_index_built_over_kept_versions_counts_each", BESIDE],
        unit: &[],
    },
    Mutation {
        name: "parallel-builds-alike-counted",
        package: Package::Core,
        breaks: "records alike of a b-tree's sorted load count one version, so collection takes the entry back while a version holds it (D1521)",
        file: "src/index/blink/loaded.rs",
        original: "count = count.saturating_add(1);",
        replacement: "count = count.saturating_add(0);",
        integration: &["kept_entries::an_index_built_over_kept_versions_counts_each", "kept_entries::a_crash_keeps_shared_entries"],
        unit: &[],
    },
    Mutation {
        name: "parallel-builds-first-failure",
        package: Package::Core,
        breaks: "the error raised is the last part's to fail, not the first one thread would meet (D1522)",
        file: "src/db/fill/sorted.rs",
        original: "if first.as_ref().is_none_or(|(at, _)| part < *at) {",
        replacement: "if first.as_ref().is_none_or(|(at, _)| part > *at) {",
        integration: &[],
        unit: &["db::fill::tests::the_first_part_to_fail_is_the_one_raised"],
    },
    Mutation {
        name: "parallel-builds-cancel",
        package: Package::Core,
        breaks: "an index statement's fills are not stopped by its session's cancel (D1523)",
        file: "src/db/index_statements.rs",
        original: "super::fill::Asked::of(st, Some(self.canceller()))",
        replacement: "super::fill::Asked::of(st, None)",
        integration: &["parallel_builds::stopped::a_build_in_parallel_is_canceled"],
        unit: &[],
    },
    Mutation {
        name: "parallel-builds-global-rows",
        package: Package::Core,
        breaks: "a global index's entries name a row by its id in its partition alone, not by its partition too (D1524)",
        file: "src/db/fill/parts.rs",
        original: "Ok((packed(id, row)?, values))",
        replacement: "Ok((row, values))",
        integration: &[
            "parallel_builds::recovered::a_global_index_is_filled_by_its_partitions_parts",
            "partitioning::global::a_global_index_is_recovered",
        ],
        unit: &[],
    },
    Mutation {
        name: "parallel-builds-degree",
        package: Package::Core,
        breaks: "a fill takes one thread whatever EXECUTOR.DEGREE says (D1525)",
        file: "src/db/fill.rs",
        original: "most.min(parts.len()).max(1)",
        replacement: "1",
        integration: &[EACH, "parallel_builds::recovered::recovery_rebuilds_each_index_in_parallel"],
        unit: &["db::fill::tests::a_fills_parts_and_degree_follow_its_settings"],
    },
    Mutation {
        name: "parallel-builds-least-rows",
        package: Package::Core,
        breaks: "a table of fewer rows than EXECUTOR.PARALLEL_MIN_ROWS is filled on many threads (D1525)",
        file: "src/db/fill.rs",
        original: "if parts.rows() < self.least {",
        replacement: "if parts.rows() < self.least && false {",
        integration: &[],
        unit: &["db::fill::tests::a_fills_parts_and_degree_follow_its_settings"],
    },
    Mutation {
        name: "parallel-builds-told",
        package: Package::Core,
        breaks: "no fill is told as an event (D1526)",
        file: "src/db/database.rs",
        original: "self.tell_built(out.is_ok());",
        replacement: "self.tell_built(false);",
        integration: &[EACH, "parallel_builds::recovered::recovery_rebuilds_each_index_in_parallel"],
        unit: &[],
    },
    Mutation {
        name: "parallel-builds-part-spill",
        package: Package::Core,
        breaks: "a part of an ordered fill is held in memory however far it passes its share of the work area (D1525, D1527)",
        file: "src/db/fill/ordered.rs",
        original: "if bytes > share.bytes {",
        replacement: "if bytes > usize::MAX {",
        integration: &[],
        unit: &["db::fill::tests::an_ordered_part_past_its_share_spills_and_reads_back"],
    },
    Mutation {
        name: "parallel-builds-ready",
        package: Package::Core,
        breaks: "a full-text document read ahead of its add is never added (D1528)",
        file: "src/index/fulltext/write.rs",
        original: "Ok(Ready { doc: Some(Doc { row, hash }), read: Some(read), key })",
        replacement: "Ok(Ready { doc: None, read: Some(read), key })",
        integration: &[EACH, BESIDE],
        unit: &[],
    },
    Mutation {
        name: "parallel-builds-hnsw-layer",
        package: Package::Core,
        breaks: "an HNSW list linking to a node not on its layer is not found broken (D1529)",
        file: "src/engine/hnsw/held.rs",
        original: "if *reaches < level {",
        replacement: "if *reaches < 0 {",
        integration: &[],
        unit: &["engine::hnsw::held::tests::a_graph_s_broken_invariants_are_each_found"],
    },
    Mutation {
        name: "parallel-builds-diskann-bound",
        package: Package::Core,
        breaks: "a DiskANN node past the degree bound is not found broken (D1529)",
        file: "src/engine/diskann/held.rs",
        original: "if edges.len() > degree {",
        replacement: "if edges.len() > usize::MAX {",
        integration: &[],
        unit: &["engine::diskann::held::tests::a_graph_s_broken_invariants_are_each_found"],
    },
    Mutation {
        name: "parallel-builds-ivf-list",
        package: Package::Core,
        breaks: "an IVF entry in a list not its centroid's is not found broken (D1529)",
        file: "src/engine/ivf/held.rs",
        original: "if list != assigned {",
        replacement: "if list == usize::MAX {",
        integration: &[],
        unit: &["engine::ivf::held::tests::lists_broken_invariants_are_each_found"],
    },
    Mutation {
        name: "parallel-builds-diskann-batch-prune",
        package: Package::Core,
        breaks: "a DiskANN back edge past R is kept unpruned under its node's lock, so a whole load's node holds more edges than its degree (D1569)",
        file: "src/engine/diskann/batched.rs",
        original: "    if list.len() <= bound.degree {",
        replacement: "    if list.len() <= bound.degree.saturating_mul(2) {",
        integration: &[RECOVERED],
        unit: &["engine::diskann::batched::tests::back_edges_fill_a_list_then_prune_it"],
    },
    Mutation {
        name: "parallel-builds-diskann-batch-own",
        package: Package::Core,
        breaks: "the out-edges each point of a DiskANN batch chose are never written, so a node keeps the edges it had before its search (D1569)",
        file: "src/engine/diskann/batched.rs",
        original: "            points.graph.set(*point, kept)?;",
        replacement: "            let _ = (point, kept);",
        integration: &[],
        unit: &["engine::diskann::batched::tests::a_pass_writes_each_points_chosen_edges_then_its_back_edges"],
    },
    Mutation {
        name: "parallel-builds-diskann-batch-share",
        package: Package::Core,
        breaks: "a DiskANN pass's batches double past a 50th of its points, so a batch's searches miss much of the graph (D1569)",
        file: "src/engine/diskann/batched.rs",
        original: "size = size.saturating_mul(2).min(most);",
        replacement: "size = size.saturating_mul(2);",
        integration: &[],
        unit: &["engine::diskann::batched::tests::batches_double_from_one_to_a_fiftieth"],
    },
];
