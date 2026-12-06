//! The mutations of a table's groups as a load adds them (RULES.md
//! R-TEST-9, D3852 to D3854) cover a directory written whole at each
//! publish, its root's stamps read as none, its write taken under the lock
//! readers wait on, a load's small groups never merged, the run a load is
//! still adding merged as it goes, and a merge that folds in entries
//! committed after the oldest snapshot.

use super::super::{Mutation, Package};

/// The unit test of the leaves a publish writes.
const LEAVES: &str = "engine::rows::frozen::paged::tests::a_publish_writes_its_last_leaves_and_root_alone";
/// The unit test of compaction's runs.
const MERGED: &str = "engine::rows::frozen::compact::tests::a_loads_small_groups_are_merged_into_full_ones";

/// Mechanisms of a load's groups whose removal must fail their tests.
pub const LOADED_GROUPS: [Mutation; 6] = [
    Mutation {
        name: "loaded-leaves-never-kept",
        package: Package::Core,
        breaks: "each publish writes every leaf of the directory again, so a load's publishes grow with the groups before them",
        file: "src/engine/rows/frozen/paged.rs",
        original: ".filter(|l| l.begins(rest));",
        replacement: ".filter(|l| l.begins(rest) && l.groups.is_empty());",
        integration: &[],
        unit: &[LEAVES],
    },
    Mutation {
        name: "loaded-root-stamps-unread",
        package: Package::Core,
        breaks: "a stored directory's stamps are read as none, so a load's open groups are seen after a restart",
        file: "src/engine/rows/frozen/paged.rs",
        original: "    if head & stamped::STAMPED != 0 {",
        replacement: "    if head & stamped::STAMPED != 0 && head == 0 {",
        integration: &[],
        unit: &["engine::rows::frozen::paged::tests::a_root_reads_back_its_count_stamps_and_leaves"],
    },
    Mutation {
        name: "loaded-directory-written-locked",
        package: Package::Core,
        breaks: "a publish writes the directory under the lock every reader and load takes, so the loads run one at a time",
        file: "src/engine/rows/frozen/freeze.rs",
        original: "        if let Err(e) = self.store_directory(&next) {",
        replacement: "        if let Err(e) = write(&self.frozen.directory).and_then(|_held| self.store_directory(&next)) {",
        integration: &[],
        unit: &["engine::rows::frozen::paged::tests::a_publish_writes_the_directory_with_its_lock_free"],
    },
    Mutation {
        name: "loaded-runs-never-merged",
        package: Package::Core,
        breaks: "a load's small groups are never merged, so a client's small batches leave the table in small groups",
        file: "src/engine/rows/frozen/compact.rs",
        original: "        if end.saturating_sub(at) >= 2 && (full || last) {",
        replacement: "        if end.saturating_sub(at) >= 2 && (full || last) && at > end {",
        integration: &[],
        unit: &[MERGED],
    },
    Mutation {
        name: "loaded-last-run-merged-while-loading",
        package: Package::Core,
        breaks: "the run a load is still adding to is merged at once, then merged again as each group joins it",
        file: "src/engine/rows/frozen/compact.rs",
        original: "        let full = groups.get(end).is_some_and(|e| e.stamp() == 0);",
        replacement: "        let full = groups.get(end).is_none_or(|e| e.stamp() == 0);",
        integration: &[],
        unit: &["engine::rows::frozen::compact::tests::the_last_run_waits_while_a_load_is_under_way"],
    },
    Mutation {
        name: "loaded-merge-folds-later-commits",
        package: Package::Core,
        breaks: "a merge folds in entries committed after the oldest snapshot, so a reader at that snapshot sees rows it must not",
        file: "src/engine/rows/frozen/compact.rs",
        original: "            if at > cutoff {",
        replacement: "            if at > cutoff && at < cutoff {",
        integration: &[],
        unit: &["engine::rows::frozen::compact::tests::a_merge_keeps_what_each_snapshot_sees"],
    },
];
