//! The mutations of recovery's look ups of one entry as it mends an index
//! (R-TEST-9, RULES.md D2750, D2753, D2754). Each built-in method answers
//! `holds` by a look up of the row's entry, and says so, a vector engine
//! by the row and the vector's hash. An index whose `holds` reads its
//! key's rows has them read once a batch. A plug-in's method that
//! SUPPORTS HOLDS is asked it. A checkpoint folds an HNSW index's change
//! log into a new image, writers going on, so an open replays only what
//! it did not fold.

use super::super::{Mutation, Package};

/// The unit test of the work mending each method's index does.
const LINEAR: &str = "db::recovery::mend::linear::mending_each_method_compares_as_much_however_large_the_index";
/// The unit test of a key's rows read once a batch.
const GROUPED: &str = "db::recovery::mend::linear::mending_reads_a_keys_rows_once_a_batch_of_a_method_that_asks_them";
/// The integration test of a plug-in's index mended by HOLDS.
const HOLDS: &str = "plugin_kinds::indexes::an_index_of_a_method_that_supports_holds_is_mended_by_it";
/// The unit test of an open after a checkpoint's fold.
const FOLDED: &str = "engine::hnsw::tests::folded::an_open_after_a_checkpoint_replays_only_the_deltas_it_did_not_fold";
/// The unit test of a crash amid a fold.
const AMID: &str = "engine::hnsw::tests::folded::a_crash_amid_a_fold_leaves_the_old_image_and_log";
/// The unit test of a save amid a fold.
const SAVED: &str = "engine::hnsw::tests::folded::a_save_amid_a_fold_gives_it_up";
/// The unit test of an open's count of its log, and a fold after it.
const OPEN_COUNT: &str = "engine::hnsw::tests::folded::an_open_counts_its_log_in_deltas_and_a_fold_after_leaves_those_past_its_mark";
/// The unit test of stale entries of a logged structure taken back.
const STALE: &str = "db::recovery::tests::stale::stale_entries_of_a_logged_structure_are_taken_back_after_its_changes_replay";
/// The integration test of each index mended after a crash to what a
/// rebuild holds, every row of one key.
const CROWDED: &str = "parallel::builds::rebuilt::recovery_mends_each_index_of_one_key_to_what_a_rebuild_holds";
/// The unit test of the counts a fold images.
const COUNTED: &str = "engine::hnsw::tests::folded::a_fold_images_the_counts_of_its_mark";

/// Each mechanism taken away, which its test must then fail.
pub const MENDED_LOOKUPS: [Mutation; 18] = [
    Mutation {
        name: "mend-holds-one-ignored",
        package: Package::Core,
        breaks: "every index's look ups are grouped by key, so a key of many rows is read whole each batch",
        file: "src/db/recovery/mend.rs",
        original: "        let one = index.holds_one();",
        replacement: "        let one = false;",
        integration: &[],
        unit: &[LINEAR, GROUPED],
    },
    Mutation {
        name: "mend-grouping-off",
        package: Package::Core,
        breaks: "an index whose holds reads its key's rows is asked them once for each row of a batch",
        file: "src/db/recovery/mend.rs",
        original: ".filter(|run| run.len() > 1)",
        replacement: ".filter(|run| run.len() > usize::MAX - 1)",
        integration: &[],
        unit: &[GROUPED],
    },
    Mutation {
        name: "mend-grouped-answer",
        package: Package::Core,
        breaks: "every entry of a key grouped is answered held, so the rows it lacks are never added",
        file: "src/db/recovery/mend.rs",
        original: "*slot = Some(rows.binary_search(&w.row).is_ok());",
        replacement: "*slot = Some(true);",
        integration: &[],
        unit: &[GROUPED],
    },
    Mutation {
        name: "ivf-holds-by-list",
        package: Package::Core,
        breaks: "an IVF index's look up of a row's entry reads the vector's whole list",
        file: "src/index/ivf.rs",
        original: "        self.ivf.holds(vector, row)",
        replacement: "        Ok(self.ivf.rows(vector)?.contains(&row))",
        integration: &[],
        unit: &[LINEAR],
    },
    Mutation {
        name: "hnsw-holds-by-chain",
        package: Package::Core,
        breaks: "an HNSW index's look up of a row's entry walks the nodes of every row of the vector",
        file: "src/index/hnsw.rs",
        original: "        self.hnsw.holds(vector, row)",
        replacement: "        Ok(self.hnsw.rows(vector)?.contains(&row))",
        integration: &[],
        unit: &[LINEAR],
    },
    Mutation {
        name: "diskann-holds-by-range",
        package: Package::Core,
        breaks: "a DiskANN index's look up of a row's entry reads the row map's range of every row of the vector",
        file: "src/index/diskann.rs",
        original: "        self.ann.holds_row(vector, row)",
        replacement: "        Ok(self.ann.rows(vector)?.contains(&row))",
        integration: &[],
        unit: &[LINEAR],
    },
    Mutation {
        name: "sparse-holds-by-range",
        package: Package::Core,
        breaks: "a sparse index's look up of a row's entry reads the documents of every row of the vector",
        file: "src/index/sparse.rs",
        original: "            Some(hash) => self.tree.holds(&hash, row),",
        replacement: "            Some(hash) => Ok(self.tree.rows(&hash)?.contains(&row)),",
        integration: &[],
        unit: &[LINEAR],
    },
    Mutation {
        name: "hnsw-row-map-unused",
        package: Package::Core,
        breaks: "an HNSW graph finds a row's node along the chain of every node of the vector's hash",
        file: "src/engine/hnsw/graph.rs",
        original: "        self.of_row(hashes, (hash, row)).find(|id| self.holds(*id, vector))",
        replacement: "        self.of_hash(hashes, hash).inspect(|_| crate::index::visited(1)).find(|id| self.row(*id) == row && self.holds(*id, vector))",
        integration: &[],
        unit: &[LINEAR],
    },
    Mutation {
        name: "plugin-holds-answer",
        package: Package::Core,
        breaks: "a plug-in's HOLDS is read the other way round, so a row it lacks is taken as held",
        file: "src/plugin/bridge/index/search.rs",
        original: "        0 => Ok(false),\n        1 => Ok(true),",
        replacement: "        0 => Ok(true),\n        1 => Ok(false),",
        integration: &[HOLDS],
        unit: &[],
    },
    Mutation {
        name: "checkpoint-fold-skipped",
        package: Package::Core,
        breaks: "a checkpoint leaves an HNSW index's log, so an open after a crash replays every insert since its last image",
        file: "src/db/checkpoint/taking.rs",
        original: "        current.methods.values().try_for_each(|method| method.fold())?;\n",
        replacement: "",
        integration: &[],
        unit: &[FOLDED],
    },
    Mutation {
        name: "hnsw-fold-never-due",
        package: Package::Core,
        breaks: "no log is folded, whatever its replay would cost",
        file: "src/engine/hnsw/fold.rs",
        original: "        deltas > nodes.saturating_add(SAVE_NODES).saturating_mul(NODE_DELTAS)",
        replacement: "        deltas > u64::MAX",
        integration: &[],
        unit: &[FOLDED, AMID],
    },
    Mutation {
        name: "hnsw-fold-logs-whole",
        package: Package::Core,
        breaks: "a fold's new log copies the old one whole, so the records its image holds are replayed again",
        file: "src/engine/hnsw/fold.rs",
        original: "self.new_log(mark).map(|tail| (since, tail))",
        replacement: "self.new_log((log.0.head, 0)).map(|tail| (since, tail))",
        integration: &[],
        unit: &[AMID],
    },
    Mutation {
        name: "hnsw-fold-counts-live",
        package: Package::Core,
        breaks: "a fold's image takes each count as it is written, so a remove after the mark is replayed over a count it already holds",
        file: "src/engine/hnsw/image.rs",
        original: "top: graph.top(), counts: Some(counts) }",
        replacement: "top: graph.top(), counts: { drop::<Vec<u32>>(counts); None } }",
        integration: &[],
        unit: &[COUNTED],
    },
    Mutation {
        name: "hnsw-fold-over-a-save",
        package: Package::Core,
        breaks: "a fold publishes over a save made since its copy, reading a log the save freed",
        file: "src/engine/hnsw/fold.rs",
        original: "        if *image_head != over {",
        replacement: "        if *image_head != over && over != over {",
        integration: &[],
        unit: &[SAVED],
    },
    Mutation {
        name: "hnsw-open-counts-records",
        package: Package::Core,
        breaks: "an open counts the log's records, not their deltas, so a fold after it reckons in two units",
        file: "src/engine/hnsw/log.rs",
        original: "                    deltas = deltas.saturating_add(n);",
        replacement: "                    deltas = deltas.saturating_add(1);",
        integration: &[],
        unit: &[OPEN_COUNT, FOLDED],
    },
    Mutation {
        name: "hybrid-text-holds-by-rows",
        package: Package::Core,
        breaks: "a hybrid index's text part reads every row of a key for each row recovery mends",
        file: "src/index/vector/hybrid/text_part.rs",
        original: "        single(text).map_or(Ok(false), |t| self.0.holds(&t, row))",
        replacement: "        single(text).map_or(Ok(false), |t| Ok(self.0.rows(&t)?.contains(&row)))",
        integration: &[],
        unit: &[LINEAR],
    },
    Mutation {
        name: "stale-logged-taken-back-at-once",
        package: Package::Core,
        breaks: "a stale entry of a logged structure is taken back as its record is met, its change taking the numbers of those after",
        file: "src/db/recovery/stale.rs",
        original: "        if index.logs_structure() {\n            deferred.push",
        replacement: "        if false {\n            deferred.push",
        integration: &[],
        unit: &[STALE],
    },
    Mutation {
        name: "recovery-mends-logged-part-alone",
        package: Package::Core,
        breaks: "recovery mends and takes back only the part of a logged structure the rows mend, so it keeps undone and collected entries",
        file: "src/db/linked.rs",
        original: "        Ok(Some(Arc::clone(self.index_of(name)?)))\n    }",
        replacement: "        self.mended_part(name)\n    }",
        integration: &[CROWDED],
        unit: &[],
    },
];
