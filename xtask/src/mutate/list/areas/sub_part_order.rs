//! The mutations of a morsel's groups handed on by sub-part (RULES.md
//! R-TEST-9, D1405) cover each partition's groups of a grouping that
//! may go wide put in the order of the sub-parts the hash bits below it
//! name.

use super::super::{Mutation, Package};

/// Mades by sub-part give a wide partition a table's groups.
const BY_SUB_PART: &str = "exec::table::made::wide::tests::mades_by_sub_part_give_a_wide_partition_a_tables_groups";

/// Rows written by partition are those appended and gathered.
const WRITTEN: &str = "exec::table::made::apart::tests::rows_written_by_partition_are_the_rows_appended_and_gathered";

/// Mechanisms whose removal must fail the requirements of a morsel's
/// groups handed on by sub-part.
pub const SUB_PART_ORDER: [Mutation; 3] = [
    Mutation {
        name: "made-by-partition-alone",
        package: Package::Core,
        breaks: "a morsel's groups are gathered by partition alone, so a wide partition's sub-part reads a line of a Made for each of its entries (RULES.md D1405)",
        file: "src/exec/table/made.rs",
        original: "let fine = fine_bits(by.len(), parts, fine);",
        replacement: "let fine = fine_bits(by.len(), parts, 0);",
        integration: &[],
        unit: &[BY_SUB_PART, WRITTEN],
    },
    Mutation {
        name: "rows-written-by-partition-alone",
        package: Package::Core,
        breaks: "a morsel's rows written by partition are not put by sub-part, so they lie apart from what the same rows appended and gathered hand on (RULES.md D1405)",
        file: "src/exec/table/made/apart.rs",
        original: "let fine = fine_bits(by.len(), parts, fine);",
        replacement: "let fine = fine_bits(by.len(), parts, 0);",
        integration: &[],
        unit: &[WRITTEN],
    },
    Mutation {
        name: "partitions-begin-at-their-sub-parts-numbers",
        package: Package::Core,
        breaks: "each partition's groups are said to begin at the bucket its number names, not at its first sub-part's, so partitions are handed groups of others (RULES.md D1405)",
        file: "src/exec/table/made.rs",
        original: "(0..=parts).map(|p| p.checked_shl(fine).and_then(|at| buckets.get(at)).copied().unwrap_or(0)).collect()",
        replacement: "(0..=parts).map(|p| buckets.get(p).copied().unwrap_or(0)).collect()",
        integration: &[],
        unit: &[BY_SUB_PART, WRITTEN],
    },
];
