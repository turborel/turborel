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
/// The DiskANN test of a load, training and consolidation.
const DISKANN_LOAD: &str = "engine::diskann::tests::linked::a_load_training_and_consolidation_reach_a_copy";
/// The test of an insert the log refuses.
const BUDGET: &str = "engine::hnsw::tests::hnsw_memory_comes_from_the_budget";
/// The test of which list a pruned list finds.
const PRUNED_FOUND: &str = "engine::hnsw::tests::linked::pruned::a_held_list_is_after_before_or_neither";
/// The test of a pruned list applied once.
const PRUNED_ONCE: &str = "engine::hnsw::tests::linked::pruned::a_pruned_list_applies_once_over_the_list_before";
/// The test of a pruned list refused.
const PRUNED_REFUSED: &str = "engine::hnsw::tests::linked::pruned::a_pruned_list_not_its_checks_is_refused";
/// The test of a copy that lost the stream.
const LOST: &str = "engine::hnsw::tests::linked::pruned::a_copy_that_lost_the_stream_waits_for_a_whole_run";
/// The test of a follower that lost the stream.
const UNFOLLOWED: &str = "standby::linked::unfollowed::a_follower_that_lost_the_stream_asks_and_holds_the_graph_again";
/// The test of asks for whole runs.
const ASKS: &str = "standby::linked::unfollowed::a_whole_run_is_logged_unless_an_ask_is_answered_or_wrong";
/// The server's test of when a node asks again.
const ASKS_AGAIN: &str = "replication::wholes::tests::asks_are_made_again_after_a_primary_changes_and_a_wait";
/// The server's test that only a whole ask is answered.
const WHOLE_ASKS: &str = "replication::wholes::tests::only_a_whole_ask_is_answered";
/// The test of a crash and its recovery.
const RECOVERED: &str = "standby::linked::recovery_holds_the_graph_the_crash_left";
/// The test of two followers holding a hybrid index's parts.
const HYBRID_FOLLOWERS: &str = "standby::linked::hybrid::two_followers_hold_both_parts_of_a_hybrid_index";
/// The test of a recovery holding a hybrid index's parts.
const HYBRID_RECOVERED: &str = "standby::linked::hybrid::recovery_holds_both_parts_of_a_hybrid_index";
/// The test of a hybrid index's part taking the rows.
const TEXT_PART: &str = "index::vector::hybrid::tests::linked::the_part_taking_the_rows_is_the_text_part";
/// The test of recovery building each index again.
const REBUILT: &str = "parallel::builds::recovered::recovery_rebuilds_each_index_in_parallel";
/// The HNSW test of a whole run cut and one ended.
const HNSW_CUT: &str = "engine::hnsw::tests::linked::a_copy_tells_a_whole_run_cut_from_one_ended";
/// The test of when recovery builds a linked index of its rows.
const RUN_CUT_RULE: &str = "db::files::reopened::tests::an_index_is_built_of_its_rows_when_its_whole_run_was_cut";
/// The test of a gap after a whole run cut.
const GAP_RULE: &str = "engine::hnsw::tests::linked::a_gap_after_a_whole_run_cut_loses_the_stream";
/// The test of a follower promoted holding a whole run cut.
const CUT_PROMOTED: &str = "standby::linked::cut::a_follower_promoted_with_a_whole_run_cut_builds_the_graph_of_its_rows";
/// The test of a follower past a gap after a whole run cut.
const CUT_GAP: &str = "standby::linked::cut::a_follower_past_a_gap_after_a_whole_run_cut_asks_for_the_graph";
/// The test of indexes mended after a checkpoint.
const MENDED: &str = "parallel::builds::mended::recovery_mends_each_index_on_many_threads_as_on_one";
/// The test of a run of a whole graph a crash cut.
const CUT_RUN: &str = "standby::linked::cut::recovery_builds_a_graph_whose_whole_run_a_crash_cut";
/// The test of a promotion building a cut run as its primary built it.
const CUT_AS_BUILT: &str = "standby::linked::cut::a_follower_promoted_with_a_whole_run_cut_builds_the_graph_as_its_primary_did";
/// The test of a graph changed outside a transaction, synced.
const SYNCED: &str = "standby::linked::synced::a_graph_changed_outside_a_transaction_is_synced";
/// The test of a graph's definition replayed before its run.
const BEGUN: &str = "standby::linked::begun::a_follower_given_a_graphs_definition_alone_builds_and_reads_none_of_it";
/// The test of what a deferred engine keeps until it opens.
const DEFERRED: &str = "index::vector::deferred::tests::a_deferred_engine_keeps_what_it_is_told_until_it_opens";
/// The test of a run cut into records.
const PIECES: &str = "db::linked::tests::a_run_is_cut_in_pieces_of_held_bytes";
/// The test of every index after its table's storage is written again.
const REWRITTEN: &str = "standby::linked::rewritten::a_follower_holds_every_index_after_its_table_is_written_again";
/// The test of a follower promoted before the run of an index made anew.
const RENEWED_PROMOTED: &str = "standby::linked::rewritten::a_follower_promoted_before_the_run_of_an_index_made_anew_builds_it";

/// Each mechanism taken away, which its test must then fail.
pub const GRAPH_LINKED: [Mutation; 49] = [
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
        file: "src/engine/linked.rs",
        original: "    if first <= seq.saturating_add(1) {",
        replacement: "    if first <= seq.saturating_add(u64::MAX) {",
        integration: &[],
        unit: &[HNSW_GAP, DISKANN_GAP],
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
        original: "                self.apply_linked(index, (*first, deltas), lsn)?;",
        replacement: "                let _ = (index, first, deltas);",
        integration: &[FOLLOWERS],
        unit: &[],
    },
    Mutation {
        name: "linked-piece-of-two",
        package: Package::Core,
        breaks: "a delta longer than a record's bytes shares its record",
        file: "src/db/linked.rs",
        original: "        if n > 0 && used > most {",
        replacement: "        if n > 1 && used > most {",
        integration: &[],
        unit: &[PIECES],
    },
    Mutation {
        name: "diskann-codebook-flushed-under-lock",
        package: Package::Core,
        breaks: "a codebook adopted while a run is applied logs the queue under the lock the apply holds, and waits on itself",
        file: "src/engine/diskann/codes.rs",
        original: "        self.write_meta(*alloc, true)\n",
        replacement: "        drop(alloc);\n        self.flush()\n",
        integration: &[],
        unit: &[DISKANN_LOAD],
    },
    Mutation {
        name: "hnsw-refused-entry-kept",
        package: Package::Core,
        breaks: "an insert whose deltas the log refuses keeps its entry counted",
        file: "src/engine/hnsw/log.rs",
        original: "            self.uncount(vector, (hash, row))?;",
        replacement: "            let _ = (vector, hash, row);",
        integration: &[],
        unit: &[BUDGET],
    },
    Mutation {
        name: "pruned-over-any-list",
        package: Package::Core,
        breaks: "a pruned list is applied over a list of its length that is not the list before",
        file: "src/engine/hnsw/pruned.rs",
        original: "    } else if held.len() == len && check(held) == was {",
        replacement: "    } else if held.len() == len {",
        integration: &[],
        unit: &[PRUNED_FOUND, PRUNED_ONCE],
    },
    Mutation {
        name: "pruned-after-applied-again",
        package: Package::Core,
        breaks: "a pruned list is applied again over the list after",
        file: "src/engine/hnsw/pruned.rs",
        original: "    if kept_check(held, kept) == after {",
        replacement: "    if kept_check(held, kept) == after && held.is_empty() {",
        integration: &[],
        unit: &[PRUNED_FOUND, PRUNED_ONCE],
    },
    Mutation {
        name: "pruned-unchecked",
        package: Package::Core,
        breaks: "a pruned list whose list after is not its check is taken",
        file: "src/engine/hnsw/pruned.rs",
        original: "        if kept_check(&ids, kept) != after || kept.is_some_and(|k| k > ids.len()) || ids.len() > most {",
        replacement: "        if kept.is_some_and(|k| k > ids.len()) || ids.len() > most {",
        integration: &[],
        unit: &[PRUNED_REFUSED],
    },
    Mutation {
        name: "unfollowed-not-told",
        package: Package::Core,
        breaks: "a copy that lost the stream is taken as following it",
        file: "src/engine/hnsw/linked.rs",
        original: "        inner.unfollowed.store(!followed, Release);",
        replacement: "        inner.unfollowed.store(false, Release);",
        integration: &[UNFOLLOWED],
        unit: &[LOST],
    },
    Mutation {
        name: "whole-asks-never-merged",
        package: Package::Core,
        breaks: "an ask made before the last whole run logs another",
        file: "src/db/linked/wholes.rs",
        original: "            if wholes.get(name).is_some_and(|last| *last > at) {",
        replacement: "            if wholes.get(name).is_some_and(|last| *last > at && at.0 == u64::MAX) {",
        integration: &[UNFOLLOWED, ASKS],
        unit: &[],
    },
    Mutation {
        name: "whole-asks-never-wait",
        package: Package::Server,
        breaks: "a node asks for a whole run each tick, its wait never kept",
        file: "server/src/replication/wholes.rs",
        original: "        if self.next.is_some_and(|next| now < next) {",
        replacement: "        if self.next.is_none() {",
        integration: &[],
        unit: &[ASKS_AGAIN],
    },
    Mutation {
        name: "whole-asks-not-after-a-change",
        package: Package::Server,
        breaks: "a node asks no new primary until its wait for the old one is over",
        file: "server/src/replication/wholes.rs",
        original: "        if self.asked != Some(primary) {",
        replacement: "        if self.asked.is_none() {",
        integration: &[],
        unit: &[ASKS_AGAIN],
    },
    Mutation {
        name: "whole-asks-share-a-tag",
        package: Package::Replication,
        breaks: "the ask takes the consensus's tag 12, and its frames are answered as asks",
        file: "replication/src/capabilities.rs",
        original: "    pub const WHOLE_WANTED: u8 = 15;",
        replacement: "    pub const WHOLE_WANTED: u8 = 12;",
        integration: &[],
        unit: &["capabilities::tests::every_tag_and_capability_is_taken_once"],
    },
    Mutation {
        name: "whole-asks-by-first-byte",
        package: Package::Server,
        breaks: "a frame is taken for an ask by its first byte alone",
        file: "server/src/replication/wholes.rs",
        original: "    let (at, name) = rest.split_first_chunk::<LSN_BYTES>()?;",
        replacement: "    let Some((at, name)) = rest.split_first_chunk::<LSN_BYTES>() else { return (tag == WHOLE_WANTED).then(|| (String::new(), Lsn(0))) };",
        integration: &[],
        unit: &[WHOLE_ASKS],
    },
    Mutation {
        name: "pruned-kept-unchecked",
        package: Package::Core,
        breaks: "a pruned list's check after leaves its count kept out, so a list of the ids after kept otherwise is passed over",
        file: "src/engine/hnsw/pruned.rs",
        original: "    bytes.extend_from_slice(&plus_one.to_le_bytes());",
        replacement: "    let _ = plus_one;",
        integration: &[],
        unit: &[PRUNED_FOUND, HNSW_FOUR],
    },
    Mutation {
        name: "hnsw-whole-lists-first",
        package: Package::Core,
        breaks: "a run of the whole graph names nodes in lists before it appends them",
        file: "src/engine/hnsw/linked.rs",
        original: "        for id in ids.clone() {\n            pending.push(&node(graph, id, &mut buf));\n        }\n",
        replacement: "",
        integration: &[],
        unit: &[HNSW_LOAD, LOST],
    },
    Mutation {
        name: "linked-index-mended",
        package: Package::Core,
        breaks: "recovery mends an index whose structure is logged, taking out the entry of a transaction left open",
        file: "src/db/linked.rs",
        original: "        if !index.logs_structure() {",
        replacement: "        if !index.logs_structure() || name.len() < usize::MAX {",
        integration: &[RECOVERED],
        unit: &[],
    },
    Mutation {
        name: "linked-index-rebuilt",
        package: Package::Core,
        breaks: "recovery builds again of its rows an index whose structure is logged, of a table the replay made",
        file: "src/db/files/reopened.rs",
        original: "self.made.contains(&ix.table)) && !self.whole(ix, linked)",
        replacement: "self.made.contains(&ix.table)) && (!self.whole(ix, linked) || !ix.name.is_empty())",
        integration: &[RECOVERED],
        unit: &[],
    },
    Mutation {
        name: "hybrid-text-part-none",
        package: Package::Core,
        breaks: "a hybrid index of a logged vector part has no part taking the rows, so its text part is never mended",
        file: "src/index/vector/hybrid/index.rs",
        original: "        self.vector.logs_structure().then(",
        replacement: "        (!self.vector.logs_structure()).then(",
        integration: &[HYBRID_FOLLOWERS, HYBRID_RECOVERED],
        unit: &[TEXT_PART],
    },
    Mutation {
        name: "hybrid-text-part-keyed-by-vector",
        package: Package::Core,
        breaks: "the text part is given a key of the vector column",
        file: "src/index/vector/hybrid/text_part.rs",
        original: "        let (text, _) = split(&key)?;",
        replacement: "        let (_, text) = split(&key)?;",
        integration: &[HYBRID_FOLLOWERS],
        unit: &[TEXT_PART],
    },
    Mutation {
        name: "hybrid-text-part-unfilled",
        package: Package::Core,
        breaks: "recovery leaves empty the text part of a hybrid index a replayed definition made",
        file: "src/db/linked.rs",
        original: "        for name in names {",
        replacement: "        for name in names.into_iter().skip(usize::MAX) {",
        integration: &[HYBRID_RECOVERED],
        unit: &[],
    },
    Mutation {
        name: "hybrid-mend-whole",
        package: Package::Core,
        breaks: "recovery mends a hybrid index a replayed definition made, entering each row in its text part twice",
        file: "src/db/files/reopened.rs",
        original: "!rebuilt(ix) && !reopened.whole(ix, logs(ix));",
        replacement: "!rebuilt(ix);",
        integration: &[HYBRID_RECOVERED],
        unit: &[],
    },
    Mutation {
        name: "hybrid-not-cut",
        package: Package::Core,
        breaks: "EXPLAIN names no cut of a hybrid index's text search",
        file: "src/index/names.rs",
        original: "    (super::HYBRID_METHOD, \"row\", super::vector::hybrid::cut_probe),",
        replacement: "    (super::HYBRID_METHOD, \"key\", super::vector::hybrid::cut_probe),",
        integration: &[],
        unit: &[TEXT_PART],
    },
    Mutation {
        name: "linked-index-records-cut",
        package: Package::Core,
        breaks: "recovery leaves empty a graph index a replayed definition made whose records a crash cut",
        file: "src/db/files/reopened.rs",
        original: "        None => replayed,",
        replacement: "        None => false,",
        integration: &[REBUILT],
        unit: &[RUN_CUT_RULE],
    },
    Mutation {
        name: "linked-index-run-cut",
        package: Package::Core,
        breaks: "recovery keeps the part of a graph index whose run of its whole a crash cut",
        file: "src/db/files/reopened.rs",
        original: "        Some(ended) => mode == Mode::Serve && !ended,",
        replacement: "        Some(_) => false,",
        integration: &[CUT_RUN],
        unit: &[RUN_CUT_RULE],
    },
    Mutation {
        name: "linked-promoted-cut-loaded-whole",
        package: Package::Core,
        breaks: "a promotion builds a cut run by the whole load's two passes, not as CREATE INDEX built it",
        file: "src/db/linked.rs",
        original: "cut.contains(&ix.name), LoadKind::BesideWriters)",
        replacement: "cut.contains(&ix.name), LoadKind::Whole)",
        integration: &[CUT_AS_BUILT],
        unit: &[],
    },
    Mutation {
        name: "deferred-sink-dropped",
        package: Package::Core,
        breaks: "a vector index read on first use never takes the sink it was given before",
        file: "src/index/vector/deferred.rs",
        original: "            Given::Sink(sink) => engine.link_to(sink, false),",
        replacement: "            Given::Sink(_) => Ok(()),",
        integration: &[FOLLOWERS],
        unit: &[DEFERRED],
    },
    Mutation {
        name: "deferred-unlinked",
        package: Package::Core,
        breaks: "a vector index not yet read says the log holds none of its structure",
        file: "src/index/vector/deferred.rs",
        original: "        self.opened().map_or(E::LINKED, Engine::logs_structure)",
        replacement: "        self.opened().is_some_and(Engine::logs_structure)",
        integration: &[],
        unit: &[DEFERRED],
    },
    Mutation {
        name: "hnsw-whole-run-unended",
        package: Package::Core,
        breaks: "a run of a whole HNSW graph logs no end, so recovery builds every graph a build logged",
        file: "src/engine/hnsw/linked.rs",
        original: "        pending.push(&[ENDED]);",
        replacement: "",
        integration: &[],
        unit: &[HNSW_CUT],
    },
    Mutation {
        name: "diskann-whole-run-unended",
        package: Package::Core,
        breaks: "a run of a whole DiskANN graph logs no end, so recovery builds every graph a build logged",
        file: "src/engine/diskann/linked.rs",
        original: "        inner.deltas.push(&[ENDED]);",
        replacement: "",
        integration: &[],
        unit: &[DISKANN_LOAD],
    },
    Mutation {
        name: "follower-collects-graph",
        package: Package::Core,
        breaks: "a follower's collection takes old versions' entries out of a graph the log holds, ahead of its primary",
        file: "src/db/linked.rs",
        original: "self.mended_part(name).ok().flatten().map(std::borrow::Cow::Owned)",
        replacement: "self.index_of(name).ok().map(std::borrow::Cow::Borrowed)",
        integration: &[HYBRID_FOLLOWERS],
        unit: &[],
    },
    Mutation {
        name: "gap-after-cut-refused",
        package: Package::Core,
        breaks: "a follower past a gap after a whole run cut refuses the log, as no log brings the run's rest",
        file: "src/engine/linked.rs",
        original: "    if run == Some(false) { Ok(Some(Applied::Lost)) }",
        replacement: "    if run.is_none() { Ok(Some(Applied::Lost)) }",
        integration: &[CUT_GAP],
        unit: &[GAP_RULE],
    },
    Mutation {
        name: "diskann-lost-unawaited",
        package: Package::Core,
        breaks: "a DiskANN copy that lost the stream past a gap applies the runs after it",
        file: "src/engine/diskann/linked.rs",
        original: "            inner.lost.store(true, Release);\n            return Ok(lost);",
        replacement: "            return Ok(lost);",
        integration: &[CUT_GAP],
        unit: &[],
    },
    Mutation {
        name: "diskann-lost-kept",
        package: Package::Core,
        breaks: "a DiskANN copy given a run of the whole still passes over the runs after it",
        file: "src/engine/diskann/linked.rs",
        original: "        if whole && applied.is_ok() {",
        replacement: "        if whole && applied.is_err() {",
        integration: &[CUT_GAP],
        unit: &[],
    },
    Mutation {
        name: "promoted-cut-kept",
        package: Package::Core,
        breaks: "a follower promoted serves a graph of which a crash cut the run of the whole",
        file: "src/db/linked.rs",
        original: "i.whole_run() == Some(false)).map(",
        replacement: "i.whole_run() == Some(true)).map(",
        integration: &[CUT_PROMOTED],
        unit: &[],
    },
    Mutation {
        name: "diskann-meta-seq-stale",
        package: Package::Core,
        breaks: "a DiskANN index checkpointed keeps a sequence short of its meta delta, so recovery meets a gap",
        file: "src/engine/diskann/linked.rs",
        original: "        taken.and(self.write_meta(*lock_builtin(&inner.alloc), false))",
        replacement: "        taken",
        integration: &[MENDED],
        unit: &[],
    },
    Mutation {
        name: "linked-run-unsynced",
        package: Package::Core,
        breaks: "a run of a whole graph, which no commit follows, is never synced, so no member is sent it",
        file: "src/db/linked.rs",
        original: "        if end <= from || self.tx.follows() {",
        replacement: "        if end >= from || self.tx.follows() {",
        integration: &[SYNCED],
        unit: &[],
    },
    Mutation {
        name: "maintained-links-unsynced",
        package: Package::Core,
        breaks: "what maintenance changes of a graph's links is left unsynced until some later commit",
        file: "src/db/maintenance.rs",
        original: "        let from = self.log.as_ref().filter(|_| logged).map(|log| log.end());",
        replacement: "        let from = self.log.as_ref().filter(|_| !logged).map(|log| log.end());",
        integration: &[SYNCED],
        unit: &[],
    },
    Mutation {
        name: "replayed-graph-built",
        package: Package::Core,
        breaks: "a copy replaying a graph index's definition builds the graph of its rows that the run after it empties",
        file: "src/db/linked.rs",
        original: "        let part = if index.logs_structure() {",
        replacement: "        let part = if !index.logs_structure() {",
        integration: &[BEGUN],
        unit: &[],
    },
    Mutation {
        name: "replayed-run-unbegun",
        package: Package::Core,
        breaks: "a graph index whose definition was replayed holds no run begun, so its checkpoint and promotion take it as whole",
        file: "src/db/linked.rs",
        original: "            index.begin_run();\n",
        replacement: "",
        integration: &[BEGUN],
        unit: &[],
    },
    Mutation {
        name: "begun-run-searched",
        package: Package::Core,
        breaks: "a graph holding a run begun and not ended answers approximate searches of the part it holds",
        file: "src/index/vector/index/parts.rs",
        original: "        if self.engine().whole_run() == Some(false) {",
        replacement: "        if self.engine().whole_run() == Some(true) {",
        integration: &[BEGUN],
        unit: &[],
    },
    Mutation {
        name: "begun-run-checkpointed",
        package: Package::Core,
        breaks: "a following checkpoint is taken while an index holds a run begun, and its files lose that it was begun",
        file: "src/db/checkpoint/following.rs",
        original: "index.whole_run() == Some(false)) else",
        replacement: "index.whole_run() == Some(true)) else",
        integration: &[BEGUN],
        unit: &[],
    },
    Mutation {
        name: "renewed-index-not-linked",
        package: Package::Core,
        breaks: "an index an ALTER TABLE makes anew is linked to no log, so a copy following holds none of its entries",
        file: "src/db/ddl.rs",
        original: "            self.link_renewed(&renewed)?;\n",
        replacement: "",
        integration: &[REWRITTEN],
        unit: &[],
    },
    Mutation {
        name: "renewed-index-not-begun",
        package: Package::Core,
        breaks: "a copy making an index anew as it replays an ALTER holds no run begun, so promoted before the run it serves the index empty",
        file: "src/db/linked/renewed.rs",
        original: "            index.begin_run();\n",
        replacement: "",
        integration: &[RENEWED_PROMOTED],
        unit: &[],
    },
];
