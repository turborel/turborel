//! The mutations of a pair's second grouping by no column counted of the
//! first's table (RULES.md R-TEST-9, D1391) cover a null key counted, an
//! argument past the grouping columns counted as rows, a set function
//! that is no COUNT given counts, the group numbered by the last of the
//! first's, and a partition of no group refused.

use super::super::{Mutation, Package};

/// The file of the counts of a table's groups.
const COUNTED: &str = "src/exec/table/counted.rs";

/// The counts of a table's groups against their rows.
const COUNTS: &str = "exec::table::counted::tests::counts_of_a_table_s_groups_are_those_of_their_rows";

/// COUNT(DISTINCT) of no GROUP BY on three threads.
const THREADS: &str = "exec::table::counted::tests::a_count_of_distinct_values_on_several_threads_is_that_of_its_rows";

/// Mechanisms whose removal must fail the requirements of the counts.
pub const COUNTED_GROUPS: [Mutation; 5] = [
    Mutation {
        name: "counted-null-key",
        package: Package::Core,
        breaks: "a group whose key is null in the column counted is counted (RULES.md D1391)",
        file: "src/exec/table/keys.rs",
        original: "if held.nulled { (0..self.len()).filter(|&g| !self.rows.is_null(g, lane)).count() } else { self.len() }",
        replacement: "self.len()",
        integration: &[],
        unit: &[COUNTS, THREADS],
    },
    Mutation {
        name: "counted-past-the-lanes",
        package: Package::Core,
        breaks: "an argument past the grouping columns is counted as rows (RULES.md D1391)",
        file: COUNTED,
        original: "Taken::Column(at) => self.keys.not_null_in(*at),",
        replacement: "Taken::Column(at) => self.keys.not_null_in(*at).or(Some(self.firsts.len())),",
        integration: &[],
        unit: &[COUNTS],
    },
    Mutation {
        name: "counted-any-function",
        package: Package::Core,
        breaks: "a set function that is no COUNT is given counts of the groups (RULES.md D1391)",
        file: COUNTED,
        original: "if !table.states.iter().all(|states| matches!(states, States::Typed(Typed::Count(_)))) {",
        replacement: "if !table.states.iter().all(|states| matches!(states, States::Typed(_))) {",
        integration: &[],
        unit: &[COUNTS],
    },
    Mutation {
        name: "counted-numbered-last",
        package: Package::Core,
        breaks: "the group is numbered by the last group's first row, not the first's (RULES.md D1391)",
        file: COUNTED,
        original: "let Some(&first) = self.firsts.first() else",
        replacement: "let Some(&first) = self.firsts.last() else",
        integration: &[],
        unit: &[COUNTS],
    },
    Mutation {
        name: "counted-no-group-refused",
        package: Package::Core,
        breaks: "a partition of no group is left to the batch, its table not made (RULES.md D1391)",
        file: COUNTED,
        original: "else { return Some(table) };",
        replacement: "else { return None };",
        integration: &[],
        unit: &[COUNTS],
    },
];
