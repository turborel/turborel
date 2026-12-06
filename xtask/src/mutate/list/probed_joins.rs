//! The mutations of where index joins probe (RULES.md R-TEST-9, D3985)
//! cover a join of two tables never probing its first table's index, and
//! the left operand of an index join of the column store left serial.

use super::{Mutation, Package};

/// The mutations of where index joins probe, in the order they run.
pub const PROBED_JOINS: [Mutation; 2] = [
    Mutation {
        name: "first-never-probed",
        package: Package::Core,
        breaks: "a join of two tables never probes its first table's index by its second's rows (D3985)",
        file: "src/physical/join.rs",
        original: "let probed_back = plain(&keys).filter(|_| !ordered);",
        replacement: "let probed_back = plain(&keys).filter(|_| false);",
        integration: &["parts::looped_parts::a_join_of_two_tables_probes_the_first_by_the_second"],
        unit: &[],
    },
    Mutation {
        name: "looped-left-serial",
        package: Package::Core,
        breaks: "the left operand of an index join over the column store is no part run in parallel (D3985)",
        file: "src/physical/parallel.rs",
        original: "    if looped::looped_left(asked.rest(), plan, deeper) {",
        replacement: "    if false && looped::looped_left(asked.rest(), plan, deeper) {",
        integration: &["parts::looped_parts::index_joins_over_a_part_give_their_rows_in_order"],
        unit: &[],
    },
];
