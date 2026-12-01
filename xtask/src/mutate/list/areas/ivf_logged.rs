//! The mutations of what an IVF index trained, logged and taken by every
//! copy, of its search cut by the lists it probes, and of each vector
//! index's fingerprint (RULES.md D1580, D1584). Only a copy taking changes
//! trains, and what it trained is logged and taken in log order by the
//! copies following and by recovery. A part declines what the serial
//! search widens past, and a cut of another copy's fingerprint. A graph's
//! fingerprint does not follow the ids its copy gave its nodes.

use super::super::{Mutation, Package};

/// The test of a copy following a log, holding its primary's lists.
const FOLLOWED: &str = "standby::trained::a_following_database_holds_the_primarys_lists";
/// The test of recovery taking what was trained.
const RECOVERED: &str = "standby::trained::recovery_takes_what_was_trained";
/// The test of a state given to log only unlogged and not following.
const GIVEN: &str = "engine::ivf::tests::logged::a_state_is_given_to_log_only_unlogged_and_not_following";
/// The test of a copy given the trained state.
const SAME_LISTS: &str = "engine::ivf::tests::logged::a_copy_given_the_trained_state_holds_the_same_lists";
/// The test of the cuts' bytes.
const CUTS: &str = "engine::ivf::tests::parts::cuts_not_of_the_copys_order_are_refused";

/// Each mechanism taken away, which its test must then fail.
pub const IVF_LOGGED: [Mutation; 17] = [
    Mutation {
        name: "ivf-trained-logged-again",
        package: Package::Core,
        breaks: "a state already logged is given to log again",
        file: "src/engine/ivf/logged.rs",
        original: "        (unlogged && !inner.following.load(Acquire)).then(",
        replacement: "        (!inner.following.load(Acquire)).then(",
        integration: &[],
        unit: &[GIVEN],
    },
    Mutation {
        name: "ivf-following-due-to-log",
        package: Package::Core,
        breaks: "a copy following keeps its maintenance due for a state it never logs",
        file: "src/engine/ivf/logged.rs",
        original: "        generation != inner.logged.load(Acquire) && !inner.following.load(Acquire)",
        replacement: "        generation != inner.logged.load(Acquire)",
        integration: &[],
        unit: &[GIVEN],
    },
    Mutation {
        name: "ivf-follower-trains",
        package: Package::Core,
        breaks: "a copy following trains of its own as its primary does",
        file: "src/engine/ivf/train.rs",
        original: "        if inner.following.load(Acquire) {\n            return dead.then_some(false);",
        replacement: "        if false {\n            return dead.then_some(false);",
        integration: &[FOLLOWED],
        unit: &[SAME_LISTS],
    },
    Mutation {
        name: "ivf-follower-load-trains",
        package: Package::Core,
        breaks: "a whole load of a copy following trains",
        file: "src/engine/ivf/train.rs",
        original: "TRAIN_PER_LIST) || inner.following.load(Acquire) {",
        replacement: "TRAIN_PER_LIST) {",
        integration: &[],
        unit: &["engine::ivf::tests::logged::a_copy_following_loads_untrained"],
    },
    Mutation {
        name: "trained-not-replayed",
        package: Package::Core,
        breaks: "replay and recovery pass over what an index trained",
        file: "src/db/recovery.rs",
        original: "                Change::Trained { index, state } => st.train_index(index, state)?,",
        replacement: "                Change::Trained { .. } => {}",
        integration: &[FOLLOWED, RECOVERED],
        unit: &[],
    },
    Mutation {
        name: "trained-not-logged",
        package: Package::Core,
        breaks: "maintenance and builds log nothing an index trained",
        file: "src/db/trained.rs",
        original: "        let Some((generation, state)) = index.trained() else { return Ok(false) };",
        replacement: "        let Some((generation, state)) = index.trained().filter(|_| false) else { return Ok(false) };",
        integration: &[FOLLOWED, RECOVERED],
        unit: &[],
    },
    Mutation {
        name: "ivf-state-uneven-floats",
        package: Package::Core,
        breaks: "a state whose floats are no whole count of centroids is read",
        file: "src/engine/ivf/logged.rs",
        original: "floats.checked_rem(dims) == Some(0)",
        replacement: "floats.checked_rem(dims).is_some()",
        integration: &[],
        unit: &["engine::ivf::tests::logged::a_trained_state_reads_back_and_malformed_ones_are_refused"],
    },
    Mutation {
        name: "ivf-part-filter-refusal-ignored",
        package: Package::Core,
        breaks: "a part whose filter refused an entry of its lists gives its rows, where the serial search widens",
        file: "src/engine/ivf/parts.rs",
        original: "                Ok((held, taken)) => refused |= taken < held,",
        replacement: "                Ok((held, taken)) => refused |= taken > held,",
        integration: &[],
        unit: &["engine::ivf::tests::parts::a_part_declines_what_the_serial_search_widens_past"],
    },
    Mutation {
        name: "ivf-part-reranked-cut",
        package: Package::Core,
        breaks: "the nearest of a quantized index that re-ranks is cut",
        file: "src/engine/ivf/parts.rs",
        original: "        nearest && state.codec.is_some() && self.inner.tuning.rerank.load(Relaxed)",
        replacement: "        nearest && state.codec.is_some() && !self.inner.tuning.rerank.load(Relaxed)",
        integration: &[],
        unit: &["engine::ivf::tests::parts::a_search_is_cut_only_into_two_parts_or_more"],
    },
    Mutation {
        name: "ivf-part-fingerprint-unchecked",
        package: Package::Core,
        breaks: "a copy of another fingerprint searches a part another copy cut",
        file: "src/engine/ivf/parts.rs",
        original: "        if theirs != print || u64::try_from(*at).ok()? != list || ends.last().is_some_and(|last| *last >= end) {",
        replacement: "        if theirs == !print || u64::try_from(*at).ok()? != list || ends.last().is_some_and(|last| *last >= end) {",
        integration: &[],
        unit: &[CUTS, "engine::ivf::tests::parts::a_copy_of_another_fingerprint_declines_the_parts"],
    },
    Mutation {
        name: "ivf-part-cuts-repeated",
        package: Package::Core,
        breaks: "a cut repeated is taken as an empty part",
        file: "src/engine/ivf/parts.rs",
        original: "        if theirs != print || u64::try_from(*at).ok()? != list || ends.last().is_some_and(|last| *last >= end) {",
        replacement: "        if theirs != print || u64::try_from(*at).ok()? != list || ends.last().is_some_and(|last| *last > end) {",
        integration: &[],
        unit: &[CUTS],
    },
    Mutation {
        name: "hnsw-fingerprint-by-id",
        package: Package::Core,
        breaks: "an HNSW graph's fingerprint follows the ids its copy gave its nodes",
        file: "src/engine/hnsw/fingerprint.rs",
        original: "        nodes.sort_by_key(|id| (self.name(*id), *id));",
        replacement: "        nodes.sort_by_key(|id| (*id, self.name(*id)));",
        integration: &[],
        unit: &["engine::hnsw::tests::fingerprint::a_graph_renumbered_keeps_its_fingerprint"],
    },
    Mutation {
        name: "diskann-fingerprint-by-id",
        package: Package::Core,
        breaks: "a DiskANN graph's fingerprint follows the numbers its copy gave its nodes",
        file: "src/engine/diskann/fingerprint.rs",
        original: "        order.sort_by_key(|(id, node)| (name(node), *id));",
        replacement: "        order.sort_by_key(|(id, node)| (*id, name(node)));",
        integration: &[],
        unit: &["engine::diskann::tests::fingerprint::a_graph_renumbered_keeps_its_fingerprint"],
    },
    Mutation {
        name: "trained-not-carried",
        package: Package::Core,
        breaks: "an index rebuilt in recovery trains of its own in place of what the log holds of it",
        file: "src/db/recovery.rs",
        original: "            if let Some(state) = self.indexes.get(&ix.name).and_then(|old| old.carried()) {",
        replacement: "            if let Some(state) = self.indexes.get(&ix.name).and_then(|old| old.carried()).filter(|_| false) {",
        integration: &[RECOVERED],
        unit: &[],
    },
    Mutation {
        name: "ivf-part-list-unchecked",
        package: Package::Core,
        breaks: "a cut ending where the copy probes another list is taken",
        file: "src/engine/ivf/parts.rs",
        original: "        if theirs != print || u64::try_from(*at).ok()? != list || ends.last().is_some_and(|last| *last >= end) {",
        replacement: "        if theirs != print || u64::try_from(*at).ok()? == !list || ends.last().is_some_and(|last| *last >= end) {",
        integration: &[],
        unit: &[CUTS],
    },
    Mutation {
        name: "nearest-declined-any-code",
        package: Package::Core,
        breaks: "an error of another code but a part's message is taken for a part declining",
        file: "src/exec/nearest/part.rs",
        original: "    e.code == declined.code && e.msg == declined.msg",
        replacement: "    e.msg == declined.msg",
        integration: &[],
        unit: &["exec::nearest::tests::a_part_declining_is_known_by_its_code_and_message"],
    },
    Mutation {
        name: "nearest-declined-tagged",
        package: Package::Core,
        breaks: "a part's declining is known only by its message with its tag, which no error keeps, so a declined part fails its read",
        file: "src/exec/nearest/part.rs",
        original: "    e.code == declined.code && e.msg == declined.msg",
        replacement: "    e.code == declined.code && e.msg == PART_DECLINED",
        integration: &[],
        unit: &["exec::nearest::tests::a_part_declining_is_known_by_its_code_and_message"],
    },
];
