//! The mutations of what an IVF index trained, logged and taken by every
//! copy, of its search cut by its lists, and of each vector
//! index's fingerprint (RULES.md D1580, D1584). Only a copy taking changes
//! trains, and what it trained is logged and taken in log order by the
//! copies following and by recovery. A search of the k nearest in rounds
//! stops where the serial search stops and keeps what it keeps, and a
//! part declines a cut of another copy's fingerprint. A graph's
//! fingerprint does not follow the ids its copy gave its nodes. A read in
//! rounds is priced by its entries, its filter's fetches, its rounds'
//! starts, what its rounds read again and its speedup spread, each as
//! measured (D1518).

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
/// The test of the choice on each side of the measured crossover.
const CROSSOVER: &str = "physical::parallel::rounds::tests::a_read_in_rounds_spreads_only_past_the_measured_crossover";
/// The test of a filter widening a read in rounds.
const WIDENED: &str = "physical::parallel::rounds::tests::a_filter_widens_a_read_in_rounds_as_its_serial_search_widens";
/// The test of a read in rounds gaining spread past its rounds and links.
const GAINS: &str = "physical::parallel::rounds::tests::a_read_in_rounds_gains_spread_past_its_rounds_and_links";
/// The test of an entry's cost by its code and dimensions.
const ENTRY: &str = "physical::parallel::rounds::tests::an_entry_costs_as_its_code_and_dimensions_measured";
/// The test of an entry read past the buffer pool.
const COLD: &str = "physical::parallel::rounds::tests::an_entry_past_the_buffer_pool_costs_its_bytes_read_cold";
/// The file of a read in rounds' prices.
const PRICES: &str = "src/physical/parallel/rounds.rs";

/// Each mechanism taken away, which its test must then fail.
pub const IVF_LOGGED: [Mutation; 33] = [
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
    Mutation {
        name: "ivf-part-fingerprint-unchecked",
        package: Package::Core,
        breaks: "a copy of another fingerprint searches a part another copy cut",
        file: "src/engine/ivf/parts.rs",
        original: "        if theirs != print || *at != list || !within || *run.get_or_insert((start, bound)) != (start, bound) {",
        replacement: "        if theirs == !print || *at != list || !within || *run.get_or_insert((start, bound)) != (start, bound) {",
        integration: &[],
        unit: &[CUTS],
    },
    Mutation {
        name: "ivf-part-list-unchecked",
        package: Package::Core,
        breaks: "a cut ending where the copy has another list is taken",
        file: "src/engine/ivf/parts.rs",
        original: "        if theirs != print || *at != list || !within || *run.get_or_insert((start, bound)) != (start, bound) {",
        replacement: "        if theirs != print || *at == !list || !within || *run.get_or_insert((start, bound)) != (start, bound) {",
        integration: &[],
        unit: &[CUTS],
    },
    Mutation {
        name: "ivf-part-run-unchecked",
        package: Package::Core,
        breaks: "cuts of two runs are taken as one",
        file: "src/engine/ivf/parts.rs",
        original: "        if theirs != print || *at != list || !within || *run.get_or_insert((start, bound)) != (start, bound) {",
        replacement: "        if theirs != print || *at != list || !within || *run.get_or_insert((start, bound)) == (usize::MAX, 0) {",
        integration: &[],
        unit: &[CUTS],
    },
    Mutation {
        name: "ivf-part-cuts-repeated",
        package: Package::Core,
        breaks: "a cut repeated is taken as an empty part",
        file: "src/engine/ivf/parts.rs",
        original: "        let within = start < end && end <= bound && ends.last().is_none_or(|last| *last < end);",
        replacement: "        let within = start < end && end <= bound && ends.last().is_none_or(|last| *last <= end);",
        integration: &[],
        unit: &[CUTS],
    },
    Mutation {
        name: "ivf-part-bound-unchecked",
        package: Package::Core,
        breaks: "a cut past its run's bound is taken",
        file: "src/engine/ivf/parts.rs",
        original: "        let within = start < end && end <= bound && ends.last().is_none_or(|last| *last < end);",
        replacement: "        let within = start < end && end <= bound.max(end) && ends.last().is_none_or(|last| *last < end);",
        integration: &[],
        unit: &[CUTS],
    },
    Mutation {
        name: "ivf-round-part-many-lists",
        package: Package::Core,
        breaks: "a round's part of several lists is searched",
        file: "src/engine/ivf/rounds.rs",
        original: "        let run = part_lists(&order, (cuts, print), n).filter(|(_, lists)| lists.len() <= 1);",
        replacement: "        let run = part_lists(&order, (cuts, print), n).filter(|(_, lists)| lists.len() <= 3);",
        integration: &[],
        unit: &["engine::ivf::tests::parts::a_round_part_is_one_list"],
    },
    Mutation {
        name: "ivf-rounds-rerank-unkept",
        package: Package::Core,
        breaks: "a quantized index that re-ranks keeps k in its rounds, not RERANK_FACTOR times k",
        file: "src/engine/ivf/rounds.rs",
        original: "        if coded && self.inner.tuning.rerank.load(Relaxed) { k.saturating_mul(RERANK_FACTOR) } else { k }",
        replacement: "        if coded && !self.inner.tuning.rerank.load(Relaxed) { k.saturating_mul(RERANK_FACTOR) } else { k }",
        integration: &[],
        unit: &["engine::ivf::tests::parts::a_search_is_cut_only_into_two_parts_or_more"],
    },
    Mutation {
        name: "ivf-rounds-stop-before-nprobe",
        package: Package::Core,
        breaks: "the rounds stop before the NPROBE lists are read",
        file: "src/engine/ivf/rounds.rs",
        original: "        if n >= probes && taken >= wanted && taken >= quota {",
        replacement: "        if taken >= wanted && taken >= quota {",
        integration: &[],
        unit: &["engine::ivf::tests::parts::rounds_stop_where_the_serial_search_stops"],
    },
    Mutation {
        name: "ivf-rounds-stop-short-of-w",
        package: Package::Core,
        breaks: "the rounds stop before the filter took the W kept",
        file: "src/engine/ivf/rounds.rs",
        original: "        if n >= probes && taken >= wanted && taken >= quota {",
        replacement: "        if n >= probes && taken >= quota {",
        integration: &[],
        unit: &[
            "engine::ivf::tests::parts::rounds_stop_where_the_serial_search_stops",
            "engine::ivf::tests::parts::rounds_widen_as_the_serial_search_does",
        ],
    },
    Mutation {
        name: "ivf-rounds-stop-short-of-quota",
        package: Package::Core,
        breaks: "the rounds stop before the filter took as many as the NPROBE lists held",
        file: "src/engine/ivf/rounds.rs",
        original: "        if n >= probes && taken >= wanted && taken >= quota {",
        replacement: "        if n >= probes && taken >= wanted {",
        integration: &[],
        unit: &[
            "engine::ivf::tests::parts::rounds_stop_where_the_serial_search_stops",
            "engine::ivf::tests::parts::rounds_widen_as_the_serial_search_does",
        ],
    },
    Mutation {
        name: "rounds-past-stop-kept",
        package: Package::Core,
        breaks: "candidates of the list at the serial stop are kept",
        file: "src/exec/parallel/rounds.rs",
        original: "        self.candidates.retain(|&(_, _, place)| place < lists);",
        replacement: "        self.candidates.retain(|&(_, _, place)| place <= lists);",
        integration: &[],
        unit: &["exec::parallel::rounds::tests::the_least_of_the_lists_before_the_stop_are_kept"],
    },
    Mutation {
        name: "rounds-memory-unchecked",
        package: Package::Core,
        breaks: "candidates beyond the budget are held",
        file: "src/exec/parallel/rounds.rs",
        original: "        self.held.resize(self.candidates.len().saturating_mul(CANDIDATE_BYTES)).is_ok()",
        replacement: "        self.held.resize(0).is_ok()",
        integration: &[],
        unit: &["exec::parallel::rounds::tests::candidates_beyond_the_budget_are_refused"],
    },
    Mutation {
        name: "rounds-shown-of-radius",
        package: Package::Core,
        breaks: "EXPLAIN shows a search within a radius in rounds",
        file: "src/physical/nearest.rs",
        original: "        self.cut == Some(crate::index::ROUNDS_CUT) && self.approximate.is_some() && self.radius().is_none()",
        replacement: "        self.cut == Some(crate::index::ROUNDS_CUT) && self.approximate.is_some()",
        integration: &["vector_indexes::rounds::the_k_nearest_in_rounds_are_the_read_alone"],
        unit: &[],
    },
    Mutation {
        name: "ivf-rounds-entries-unpriced",
        package: Package::Core,
        breaks: "a read in rounds prices the entries it measures at nothing",
        file: PRICES,
        original: "    let each = entry_cost(round.coded, round.dims) + cold_cost(round, pool) + kept.map_or(0.0_f64, |_| FILTERED_ENTRY_COST);",
        replacement: "    let each = kept.map_or(0.0_f64, |_| FILTERED_ENTRY_COST);",
        integration: &[],
        unit: &[CROSSOVER, WIDENED],
    },
    Mutation {
        name: "ivf-rounds-filter-unpriced",
        package: Package::Core,
        breaks: "a read in rounds prices its filter's fetches at nothing",
        file: PRICES,
        original: "kept.map_or(0.0_f64, |_| FILTERED_ENTRY_COST);",
        replacement: "0.0_f64;",
        integration: &[],
        unit: &[CROSSOVER, WIDENED],
    },
    Mutation {
        name: "ivf-rounds-starts-free",
        package: Package::Core,
        breaks: "a read in rounds prices its rounds' starts at nothing",
        file: PRICES,
        original: "    let rounds_cost = cost_of(rounds) * (ROUND_COST + trips * OPENED_MORSELS);",
        replacement: "    let rounds_cost = cost_of(rounds) * trips * OPENED_MORSELS;",
        integration: &[],
        unit: &[CROSSOVER, GAINS],
    },
    Mutation {
        name: "ivf-rounds-speedup-whole",
        package: Package::Core,
        breaks: "a read in rounds counts its whole work gained spread",
        file: PRICES,
        original: "    work * (1.0_f64 - again / SPREAD_SPEEDUP) > rounds_cost + lists_cost",
        replacement: "    work > rounds_cost + lists_cost",
        integration: &[],
        unit: &[CROSSOVER, GAINS],
    },
    Mutation {
        name: "ivf-rounds-read-once",
        package: Package::Core,
        breaks: "a filter's rounds are priced as reading their entries once",
        file: PRICES,
        original: "    let again = if kept.is_some() && lists < round.all { READ_AGAIN } else { 1.0_f64 };",
        replacement: "    let again = 1.0_f64;",
        integration: &[],
        unit: &[CROSSOVER, WIDENED],
    },
    Mutation {
        name: "ivf-rounds-no-least-entry",
        package: Package::Core,
        breaks: "a full vector of few dimensions is priced below what it measured",
        file: PRICES,
        original: "    (base + cost_of(dims.min(KNEE_DIMS)) * each).max(least) + past",
        replacement: "    base + cost_of(dims.min(KNEE_DIMS)) * each + past",
        integration: &[],
        unit: &[ENTRY],
    },
    Mutation {
        name: "ivf-rounds-no-knee",
        package: Package::Core,
        breaks: "a full vector past 256 dimensions is priced below what it measured",
        file: PRICES,
        original: "    let past = cost_of(dims.saturating_sub(KNEE_DIMS)) * PAST_KNEE;",
        replacement: "    let past = 0.0_f64;",
        integration: &[],
        unit: &[ENTRY, COLD],
    },
    Mutation {
        name: "ivf-rounds-cold-free",
        package: Package::Core,
        breaks: "an index larger than the buffer pool is priced as if the pool held it",
        file: PRICES,
        original: "    if round.live.saturating_mul(bytes) > pool { cost_of(bytes) * COLD_BYTE } else { 0.0_f64 }",
        replacement: "    0.0_f64",
        integration: &[],
        unit: &[COLD],
    },
];
