//! Mutations of the overflow tree of duplicated rectangles (RULES.md
//! R-TEST-9, D2752) cover rows that never overflow or never come back,
//! rows dropped while a scan may read them, moved entries left in their
//! leaf, a count of rows not kept, overflow rows skipped by a scan, a look
//! up, nearest neighbours, a join, a packed load or an estimate, a load's
//! old generation dropped at once, an overflow tree the meta page does not
//! name, generations given twice, rows read in turns that stop at the
//! first (D2890), a leaf read for overflow rows that holds none or not
//! read for them though it holds some (D2894), a join's pair of leaves
//! paired as plain though one holds some (D2894), a node's unsound
//! rectangle kept by the parse that judges them all at once (D2894), a
//! nearest search's overflow rows named by another rectangle's place, and
//! the list of their rectangles left uncharged as its queue grows (D2896).

use super::{Mutation, Package};

const WRITE: &str = "src/engine/rtree/overflow/write.rs";
const PAST: &str = "engine::rtree::tests::overflow::rows_past_the_threshold_go_to_the_overflow_tree";
const COLLAPSE: &str = "engine::rtree::tests::overflow::rows_collapse_back_at_half_the_threshold";
const ACROSS: &str = "engine::rtree::tests::overflow::a_scan_across_a_collapse_gives_each_row_once";
const COMPARED: &str = "engine::rtree::tests::overflow::a_look_up_compares_as_many_entries_however_many_rows_share_it";
const REOPEN: &str = "engine::rtree::tests::overflow::a_reopened_tree_finds_its_overflow_tree";
const NEAREST: &str = "engine::rtree::tests::overflow_reads::nearest_neighbours_order_overflow_rows_by_row_id";
const JOIN: &str = "engine::rtree::tests::overflow_reads::a_join_pairs_every_overflow_row";
const PACK: &str = "engine::rtree::tests::overflow_reads::a_packed_load_makes_long_runs_overflow_rows";
const LOAD: &str = "engine::rtree::tests::overflow_reads::a_load_over_overflow_rows_keeps_them";
const ESTIMATE: &str = "engine::rtree::tests::overflow_reads::estimates_count_overflow_rows";
const TURNS: &str = "engine::rtree::tests::overflow_reads::overflow_rows_are_read_in_turns_each_once";
const ONLY: &str = "engine::rtree::tests::overflow_reads::only_a_leaf_holding_overflow_rows_is_read_for_them";
const NODE: &str = "src/engine/rtree/node.rs";
const FOUND: &str = "        self.overflowing = level == 0 && values & OVERFLOWED != 0;\n";
const INDEX: &str = "index::rtree::tests::duplicates::a_look_up_and_a_remove_compare_as_many_however_many_rows_share_a_key";

/// The mutations of the overflow tree, in the order they run.
pub const RTREE_OVERFLOW: [Mutation; 22] = [
    Mutation {
        name: "rtree-overflow-never",
        package: Package::Core,
        breaks: "a rectangle's rows never move to the overflow tree, so a look up reads every one of them",
        file: WRITE,
        original: "found.ordinary >= self.overflow_threshold()",
        replacement: "found.ordinary >= usize::MAX",
        integration: &[],
        unit: &[PAST, COMPARED, INDEX],
    },
    Mutation {
        name: "rtree-overflow-never-collapses",
        package: Package::Core,
        breaks: "rows left few in the overflow tree never come back as ordinary entries",
        file: WRITE,
        original: "rows > 0 && usize::try_from(rows).unwrap_or(usize::MAX).saturating_add(ordinary) <= half",
        replacement: "rows > 0 && half == usize::MAX",
        integration: &[],
        unit: &[COLLAPSE],
    },
    Mutation {
        name: "rtree-overflow-drops-at-once",
        package: Package::Core,
        breaks: "a collapse drops its rows from the overflow tree while a scan may still read them",
        file: WRITE,
        original: "            self.drop_later(marker.bounds, marker.id);",
        replacement: "            let _ = self.drop_rows(marker.bounds, marker.id);",
        integration: &[],
        unit: &[ACROSS],
    },
    Mutation {
        name: "rtree-overflow-keeps-moved",
        package: Package::Core,
        breaks: "entries moved to the overflow tree stay in their leaf too, so scans give them twice",
        file: WRITE,
        original: "node.entries.retain(|e| e.bounds != bounds || e.overflowed());",
        replacement: "node.entries.retain(|_| true);",
        integration: &[],
        unit: &[PAST],
    },
    Mutation {
        name: "rtree-overflow-uncounted-rows",
        package: Package::Core,
        breaks: "a row added to the overflow tree is not counted in the entry standing for its rows",
        file: WRITE,
        original: "let rows = entry.rows().checked_add(1)",
        replacement: "let rows = entry.rows().checked_add(0)",
        integration: &[],
        unit: &[PAST],
    },
    Mutation {
        name: "rtree-overflow-holds-misses",
        package: Package::Core,
        breaks: "a look up never seeks the row in the overflow tree",
        file: WRITE,
        original: "self.overflowed()?.get(&key(bounds, marker.id, row))?.is_some()",
        replacement: "marker.id == u64::MAX",
        integration: &[],
        unit: &[PAST],
    },
    Mutation {
        name: "rtree-overflow-scan-skips",
        package: Package::Core,
        breaks: "a scan gives none of the rows an entry standing for overflow rows names",
        file: "src/engine/rtree/scan.rs",
        original: "Ok(rows) => self.rows = Some((entry.bounds, rows)),",
        replacement: "Ok(_) => {}",
        integration: &[],
        unit: &[PAST],
    },
    Mutation {
        name: "rtree-overflow-nearest-skips",
        package: Package::Core,
        breaks: "nearest neighbours skip every other overflow row",
        file: "src/engine/rtree/nearest.rs",
        original: "(bounds, generation), row.checked_add(1))",
        replacement: "(bounds, generation), row.checked_add(2))",
        integration: &[],
        unit: &[NEAREST],
    },
    Mutation {
        name: "rtree-overflow-join-ids",
        package: Package::Core,
        breaks: "a join pairs an entry standing for overflow rows as one row, its generation",
        file: "src/engine/rtree/join.rs",
        original: "if !left.overflowed() && !right.overflowed() {",
        replacement: "if left.id != u64::MAX {",
        integration: &[],
        unit: &[JOIN],
    },
    Mutation {
        name: "rtree-overflow-pack-held",
        package: Package::Core,
        breaks: "a load held in memory keeps a long run of one rectangle as ordinary entries",
        file: "src/engine/rtree/pack/runs.rs",
        original: "if run.len() > threshold",
        replacement: "if run.len() > usize::MAX",
        integration: &[],
        unit: &[PACK],
    },
    Mutation {
        name: "rtree-overflow-pack-spilled",
        package: Package::Core,
        breaks: "a spilled load keeps a long run of one rectangle as ordinary entries",
        file: "src/engine/rtree/pack/runs.rs",
        original: "while self.run.len() <= self.threshold {",
        replacement: "while self.run.len() <= usize::MAX {",
        integration: &[],
        unit: &[PACK],
    },
    Mutation {
        name: "rtree-overflow-load-drops-at-once",
        package: Package::Core,
        breaks: "a load drops the old tree's overflow rows while a scan of it may still read them",
        file: "src/engine/rtree/pack.rs",
        original: "            self.drop_later(bounds, generation);",
        replacement: "            let _ = self.drop_rows(bounds, generation);",
        integration: &[],
        unit: &[LOAD],
    },
    Mutation {
        name: "rtree-overflow-estimate",
        package: Package::Core,
        breaks: "an estimate counts an entry standing for overflow rows as one row",
        file: "src/engine/rtree/estimate.rs",
        original: ".map(Entry::rows)",
        replacement: ".map(|_| 1_u64)",
        integration: &[],
        unit: &[ESTIMATE],
    },
    Mutation {
        name: "rtree-overflow-unnamed",
        package: Package::Core,
        breaks: "the meta page does not name the overflow tree, so a reopened tree cannot read its rows",
        file: "src/engine/rtree/meta.rs",
        original: "bytes.put_u64(meta.overflow.map_or(NO_OVERFLOW, |page| page.0));",
        replacement: "bytes.put_u64(NO_OVERFLOW);",
        integration: &[],
        unit: &[REOPEN],
    },
    Mutation {
        name: "rtree-overflow-generations-repeat",
        package: Package::Core,
        breaks: "every overflow generation is the same, so a load's packed rows meet the old tree's",
        file: "src/engine/rtree/overflow.rs",
        original: "let next = given.checked_add(1)",
        replacement: "let next = given.checked_add(0)",
        integration: &[],
        unit: &[LOAD],
    },
    Mutation {
        name: "rtree-overflow-one-turn",
        package: Package::Core,
        breaks: "the rows of a generation stop at the first turn, so a scan misses those past a leaf's share",
        file: "src/engine/rtree/overflow.rs",
        original: "self.from = held.last().and_then(|(row, _)| row.checked_add(1));",
        replacement: "self.from = None;",
        integration: &[],
        unit: &[TURNS],
    },
    Mutation {
        name: "rtree-overflow-every-leaf",
        package: Package::Core,
        breaks: "every leaf a scan reads is read by the loop that looks for overflow rows, a leaf of none too",
        file: NODE,
        original: FOUND,
        replacement: "        self.overflowing = level == 0;\n",
        integration: &[],
        unit: &[ONLY],
    },
    Mutation {
        name: "rtree-overflow-no-leaf",
        package: Package::Core,
        breaks: "no leaf is read for overflow rows, so a scan gives an entry standing for them as one row",
        file: NODE,
        original: FOUND,
        replacement: "        self.overflowing = false;\n",
        integration: &[],
        unit: &[ONLY, PAST],
    },
    Mutation {
        name: "rtree-overflow-nearest-place",
        package: Package::Core,
        breaks: "a nearest search names every overflow entry by the first one's place, so another rectangle's rows are sought",
        file: "src/engine/rtree/nearest.rs",
        original: "                Item::Rows(overflowed.len().saturating_sub(1), 0)\n",
        replacement: "                Item::Rows(0, 0)\n",
        integration: &[],
        unit: &["engine::rtree::tests::overflow_reads::nearest_neighbours_keep_each_rectangles_overflow_rows_apart"],
    },
    Mutation {
        name: "rtree-overflow-join-plain",
        package: Package::Core,
        breaks: "a join pairs two leaves as plain though one holds an entry standing for overflow rows, so that entry pairs as one row",
        file: "src/engine/rtree/join.rs",
        original: "            let plain = !left.overflowing && !right.overflowing;\n",
        replacement: "            let plain = true;\n",
        integration: &[],
        unit: &["engine::rtree::tests::overflow_reads::a_join_pairs_every_overflow_row"],
    },
    Mutation {
        name: "rtree-overflow-nearest-beside",
        package: Package::Core,
        breaks: "a nearest search's queue, grown, charges its own room alone, so the list beside it is no longer held (RULES.md D2896)",
        file: "src/engine/rtree/nearest/runs.rs",
        original: ".and_then(|own| own.checked_add(self.beside))",
        replacement: "",
        integration: &[],
        unit: &["engine::rtree::nearest::runs::tests::bytes_beside_the_runs_stay_charged_as_they_grow"],
    },
    Mutation {
        name: "rtree-node-judged-sound",
        package: Package::Core,
        breaks: "a node's parse keeps a rectangle not finite or reversed, as it judges every one and refuses none (RULES.md D2894)",
        file: NODE,
        original: "            sound &= judged;\n",
        replacement: "",
        integration: &[],
        unit: &["engine::rtree::tests::damage::invalid_node_fields_are_refused"],
    },
];
