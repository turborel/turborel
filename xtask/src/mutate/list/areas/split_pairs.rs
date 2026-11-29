//! The mutations of a pair's partition merged and grouped again a
//! sub-part at a time (RULES.md R-TEST-9, D1326) cover which groups a
//! sub-part takes, which partitions are split, what the sub-parts'
//! second tables merge, which set functions allow it, the order the
//! partition's groups are given in, how often a pair's side is taken
//! (D1324), and the order the units are taken in (D1435).

use super::super::{Mutation, Package};

/// The file a partition's groups are merged a sub-part at a time in.
const MADE: &str = "src/exec/table/made/split.rs";

/// The file the last wave is split into units in.
const WAVE: &str = "src/exec/parallel/grouped/waves/split.rs";

/// The file the second's tables of the sub-parts are merged in.
const REGROUPED: &str = "src/exec/parallel/grouped/regrouped.rs";

/// The file that judges which set functions merge in any order.
const ANY_ORDER: &str = "src/exec/table/states/any_order.rs";

/// A partition's sub-parts hold its groups each once.
const SUB_PARTS: &str = "exec::table::made::split::tests::a_partitions_sub_parts_hold_its_groups_each_once";

/// A partition past a thread's share is split.
const UNITS: &str = "exec::parallel::grouped::waves::split::tests::a_partition_past_a_threads_share_is_split_into_sub_parts";

/// The last wave's units are taken largest first.
const LARGEST_FIRST: &str = "exec::parallel::grouped::waves::split::tests::the_last_waves_units_are_taken_largest_first";

/// A pair split into sub-parts gives the groups merged alone.
const MERGED_ALONE: &str = "exec::parallel::grouped::waves::tests::split::a_pair_split_into_sub_parts_gives_the_groups_merged_alone";

/// A split partition's groups given in the order of their numbers.
const IN_ORDER: &str = "exec::parallel::grouped::waves::tests::split::a_split_partition_gives_its_groups_in_the_order_of_their_numbers";

/// A sided pair split into sub-parts takes its side once.
const SIDE_ONCE: &str = "exec::parallel::grouped::waves::tests::split::a_sided_pair_split_into_sub_parts_takes_its_side_once";

/// Mechanisms whose removal must fail the requirements of a partition
/// split into sub-parts.
pub const SPLIT_PAIRS: [Mutation; 10] = [
    Mutation {
        name: "sub-part-takes-the-groups-of-those-before",
        package: Package::Core,
        breaks: "a sub-part takes the groups the sub-parts before it name too, so a group is merged in several (RULES.md D1326)",
        file: MADE,
        original: "sub_of(hash, bits) == sub",
        replacement: "sub_of(hash, bits) <= sub",
        integration: &[],
        unit: &[SUB_PARTS],
    },
    Mutation {
        name: "partition-split-whatever-its-set-functions",
        package: Package::Core,
        breaks: "a partition is split whatever the set functions of its pair, so an approximate sum is added in another order (RULES.md D1326)",
        file: WAVE,
        original: "let subs = if splits && degree > 1 && shares > 1 {",
        replacement: "let subs = if degree > 1 && shares > 1 {",
        integration: &[],
        unit: &[UNITS],
    },
    Mutation {
        name: "second-tables-of-sub-parts-not-merged",
        package: Package::Core,
        breaks: "the second's tables of a partition's sub-parts are not merged, so the partition keeps the first sub-part's groups alone (RULES.md D1326)",
        file: REGROUPED,
        original: "            table.absorb_keeping_firsts(&made)?;",
        replacement: "            drop(made);",
        integration: &[],
        unit: &[MERGED_ALONE],
    },
    Mutation {
        name: "every-set-function-merged-in-any-order",
        package: Package::Core,
        breaks: "an approximate sum and an extreme of texts are taken to merge in any order, so a split partition's sum is rounded otherwise (RULES.md D1326)",
        file: ANY_ORDER,
        original: "matches!(column, Some(Typed::Count(_) | Typed::Exact(_)))",
        replacement: "column.is_some()",
        integration: &[],
        unit: &[MERGED_ALONE],
    },
    Mutation {
        name: "sub-part-forgets-the-frozen-groups",
        package: Package::Core,
        breaks: "a sub-part merges the wave's groups alone, so those the waves before froze are lost (RULES.md D1326)",
        file: WAVE,
        original: "        table.absorb_sub(made, None, sub)?;",
        replacement: "        let _ = (made, sub);",
        integration: &[],
        unit: &[MERGED_ALONE],
    },
    Mutation {
        name: "split-partition-not-put-in-order",
        package: Package::Core,
        breaks: "a split partition's groups are given in the order of their sub-parts, not of their numbers (RULES.md D1326)",
        file: WAVE,
        original: "    rows.sort_unstable_by_key(|row| row.0);",
        replacement: "    let _ = &mut rows;",
        integration: &[],
        unit: &[IN_ORDER],
    },
    Mutation {
        name: "sub-part-takes-the-side",
        package: Package::Core,
        breaks: "each sub-part's second table takes a pair's side, so a group several sub-parts make counts it as often (RULES.md D1326)",
        file: WAVE,
        original: "outer.sub_table(table, (runner, &grouping.seed))?",
        replacement: "outer.second_table(table, (runner, &grouping.seed))?",
        integration: &[],
        unit: &[SIDE_ONCE],
    },
    Mutation {
        name: "part-judged-by-its-merge",
        package: Package::Core,
        breaks: "a function merging a part of the first is judged as its own, so no pair beside a plain function splits (RULES.md D1326)",
        file: ANY_ORDER,
        original: "let judged = part.filter(|_| merges).unwrap_or(agg);",
        replacement: "let judged = part.filter(|_| !merges).unwrap_or(agg);",
        integration: &[],
        unit: &[MERGED_ALONE],
    },
    Mutation {
        name: "side-function-judged",
        package: Package::Core,
        breaks: "a function kept in a pair's side is judged as its own merge, so no sided pair is split (RULES.md D1326, D1324)",
        file: ANY_ORDER,
        original: "if sided.get(i).is_some_and(Option::is_some) {",
        replacement: "if sided.get(i).is_some_and(Option::is_none) {",
        integration: &[],
        unit: &[SIDE_ONCE],
    },
    Mutation {
        name: "last-wave-units-taken-least-first",
        package: Package::Core,
        breaks: "the last wave's units are taken least first, so a heavy partition runs on alone after the rest (RULES.md D1435)",
        file: WAVE,
        original: "order.sort_by_key(|&at| std::cmp::Reverse(units.get(at).map_or(0, holds)));",
        replacement: "order.sort_by_key(|&at| units.get(at).map_or(0, holds));",
        integration: &[],
        unit: &[LARGEST_FIRST],
    },
];
