//! The mutations of a graph's nearest read cut into shares of one whole
//! walk (RULES.md D1584). A cut must ascend and be of one stamp, a member
//! walks a part only of the cut's sequence and then its fingerprint, a
//! fingerprint is kept only by a sequence that did not move while it was
//! made, each part keeps only its share's rows, and the spread's cost
//! counts each member's walk and gives back no more than the candidates.
//! A select list naming the vector and its distance still reads the index
//! (D94).

use super::super::{Mutation, Package};

/// The test of reading cuts as shares.
const READ: &str = "index::shares::tests::cuts_read_as_shares_only_whole_ascending_and_of_one_stamp";
/// The test of a copy's stamp checked against the cut's.
const ALIKE: &str = "index::shares::tests::a_copy_walks_parts_only_of_its_own_sequence_and_fingerprint";
/// The test of a fingerprint kept by its sequence.
const KEPT: &str = "index::vector::index::print::tests::a_fingerprint_is_kept_until_its_sequence_moves";
/// The test of a walk that gives the rows asked not spreading by cost.
const PRICED: &str = "physical::parallel::spread::walked::tests::a_walk_giving_the_rows_asked_does_not_spread_by_cost";
/// The test of the rows given back and the parts no more than the candidates.
const CAPPED: &str = "physical::parallel::spread::walked::tests::a_walk_gives_back_and_is_cut_no_more_than_its_candidates";
/// The random queries through every method's index.
const RANDOM: &str = "random_queries::indexed::random_queries_through_each_index_answer_alike_spread";
/// The test of a select list naming the vector and its distance.
const SELECTED: &str = "vector_indexes::a_select_list_of_the_vector_and_its_distance_reads_the_index_d94";

/// Each mechanism taken away, which its test must then fail.
pub const WALK_SHARES: [Mutation; 10] = [
    Mutation {
        name: "shares-cuts-unordered",
        package: Package::Core,
        breaks: "cuts that do not ascend are read as shares",
        file: "src/index/shares.rs",
        original: "            let ascends = ends.last().is_none_or(|last| *last < end);",
        replacement: "            let ascends = true;",
        integration: &[],
        unit: &[READ],
    },
    Mutation {
        name: "shares-stamps-mixed",
        package: Package::Core,
        breaks: "cuts of two stamps are read as shares of one",
        file: "src/index/shares.rs",
        original: "            let first = *stamp.get_or_insert((seq, print));\n            if !ascends || first != (seq, print) {",
        replacement: "            let first = *stamp.get_or_insert((seq, print));\n            if !ascends || first.0 != seq {",
        integration: &[],
        unit: &[READ],
    },
    Mutation {
        name: "shares-sequence-unchecked",
        package: Package::Core,
        breaks: "a copy of another sequence walks a part, its fingerprint made to see",
        file: "src/index/shares.rs",
        original: "    seq == Some(their_seq) && print() == Some(their_print)",
        replacement: "    print() == Some(their_print)",
        integration: &[],
        unit: &[ALIKE],
    },
    Mutation {
        name: "shares-fingerprint-unchecked",
        package: Package::Core,
        breaks: "a copy of the cut's sequence and another graph walks a part",
        file: "src/index/shares.rs",
        original: "    seq == Some(their_seq) && print() == Some(their_print)",
        replacement: "    seq == Some(their_seq)",
        integration: &[],
        unit: &[ALIKE],
    },
    Mutation {
        name: "print-kept-while-moving",
        package: Package::Core,
        breaks: "a fingerprint made while a writer moved the sequence is kept",
        file: "src/index/vector/index/print.rs",
        original: "        if let Some(at) = before\n            && seq() == Some(at)\n",
        replacement: "        if let Some(at) = before\n",
        integration: &[],
        unit: &[KEPT],
    },
    Mutation {
        name: "print-kept-at-zero",
        package: Package::Core,
        breaks: "a fingerprint is kept by the sequence of a graph no logged change reached",
        file: "src/index/vector/index/print.rs",
        original: "        let before = seq().filter(|s| *s > 0);",
        replacement: "        let before = seq();",
        integration: &[],
        unit: &[KEPT],
    },
    Mutation {
        name: "walk-shares-every-row",
        package: Package::Core,
        breaks: "each part keeps every candidate of the walk, so the parts give a row more than once",
        file: "src/exec/nearest/walked.rs",
        original: ".filter(|(_, _, row)| self.shares.holds(n, *row))",
        replacement: ".filter(|(_, _, row)| self.shares.holds(0, *row) || n > 0)",
        integration: &[RANDOM],
        unit: &[],
    },
    Mutation {
        name: "walk-priced-at-nothing",
        package: Package::Core,
        breaks: "a member's walk is not counted, so a read sharing little of it spreads",
        file: "src/physical/parallel/spread/walked.rs",
        original: "    let opened = trips * super::OPENED_MORSELS + descent * cost_of(walk.expanded);",
        replacement: "    let opened = trips * super::OPENED_MORSELS;",
        integration: &[],
        unit: &[PRICED],
    },
    Mutation {
        name: "walk-given-uncapped",
        package: Package::Core,
        breaks: "the rows given back are counted past the candidates the walk gives",
        file: "src/physical/parallel/spread/walked.rs",
        original: "cost_of(first.saturating_mul(morsels).min(walk.given))",
        replacement: "cost_of(first.saturating_mul(morsels))",
        integration: &[],
        unit: &[CAPPED],
    },
    Mutation {
        name: "nearest-selected-vector-scanned",
        package: Package::Core,
        breaks: "a select list naming the vector and its distance reads the whole table",
        file: "src/physical/nearest.rs",
        original: "    if !inner.iter().all(|e| matches!(e, Expr::Column(_)) || distance_call(e).is_some()) {",
        replacement: "    if !inner.iter().all(|e| matches!(e, Expr::Column(_))) {",
        integration: &[SELECTED],
        unit: &[],
    },
];
