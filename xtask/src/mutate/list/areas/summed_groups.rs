//! The mutations of the sums a group keeps of its columns of exact
//! numbers, and of SUM, AVG and COUNT of a column answered by them
//! (R-TEST-9, RULES.md D4020). A chunk's sum made of its values and of
//! its records, a summary's of its chunks', both written and read back,
//! a group whose sum is not known read by batch, and the executor feeding
//! sums and counts only where they are the scan's.

use super::super::{Mutation, Package};

/// The values a chunk's sum is made of.
const COLUMN: &str = "src/engine/columns/group/column.rs";
/// The executor's feeding of summaries.
const COUNT: &str = "src/exec/batch/count.rs";
/// The core's test of chunks' and summaries' sums.
const KEPT: &str = "engine::columns::group::tests::summed::a_group_keeps_each_chunks_sum_and_its_summary_theirs";
/// The core's test of sums read back.
const READ_BACK: &str = "engine::columns::group::tests::summed::sums_read_back_from_a_header_and_a_directory";
/// The core's test of a group of no known sum read by batch.
const UNKNOWN: &str = "engine::rows::frozen::tests::summed::a_group_whose_sum_is_not_known_is_read_by_batch";
/// The core's test of sums given to SUM and AVG.
const GIVEN: &str = "functions::sum::tests::a_sum_given_finishes_as_its_values_do";
/// The integration test of sums over random tables.
const RANDOM: &str = "summarized::summed::sums_by_summaries_are_the_scans_over_random_tables";
/// The integration test of sums that could raise.
const RAISE: &str = "summarized::summed::a_sum_that_could_raise_is_left_to_the_scan";

/// Each mechanism taken away, which its test must then fail.
pub const SUMMED_GROUPS: [Mutation; 12] = [
    Mutation {
        name: "summed-values-first-only",
        package: Package::Core,
        breaks: "a chunk's sum of values is its first value alone (RULES.md D4020)",
        file: COLUMN,
        original: "adding.add(if let Value::Exact(d) = v.as_ref() { Some(*d) } else { None }, Decimal::wide_add);",
        replacement: "adding.add(if let Value::Exact(d) = v.as_ref() { Some(*d) } else { None }, |t, _| Some(t));",
        integration: &[],
        unit: &[KEPT],
    },
    Mutation {
        name: "summed-records-unscaled",
        package: Package::Core,
        breaks: "a chunk's sum of records is taken at scale 0, not the column's (RULES.md D4020)",
        file: COLUMN,
        original: "adding.sum().map(|units| Decimal::new(units, scale))",
        replacement: "adding.sum().map(|units| Decimal::new(units, 0))",
        integration: &[],
        unit: &[KEPT],
    },
    Mutation {
        name: "summed-records-wrap",
        package: Package::Core,
        breaks: "a chunk's sum of records wraps past 128 bits, not left unknown (RULES.md D4020)",
        file: COLUMN,
        original: "adding.add(Some(k), i128::checked_add);",
        replacement: "adding.add(Some(k), |t, v| Some(t.wrapping_add(v)));",
        integration: &[],
        unit: &[KEPT],
    },
    Mutation {
        name: "summed-null-chunks-unknown",
        package: Package::Core,
        breaks: "a chunk of nulls alone makes its column's sum unknown, not zero (RULES.md D4020)",
        file: "src/engine/columns/group/summary.rs",
        original: ".filter(|z| z.nulls < z.run.rows)",
        replacement: ".filter(|z| z.nulls <= z.run.rows)",
        integration: &[],
        unit: &[READ_BACK],
    },
    Mutation {
        name: "summed-header-unread",
        package: Package::Core,
        breaks: "a header's sums are not read back (RULES.md D4020)",
        file: "src/engine/columns/group/header/sums.rs",
        original: "zone.sum = sum;",
        replacement: "zone.sum = sum.and(None);",
        integration: &[],
        unit: &[READ_BACK],
    },
    Mutation {
        name: "summed-directory-unwritten",
        package: Package::Core,
        breaks: "a directory's summary writes no sum (RULES.md D4020)",
        file: "src/engine/columns/group/header.rs",
        original: "put_sum(out, overall.sum);",
        replacement: "put_sum(out, overall.sum.and(None));",
        integration: &[],
        unit: &[READ_BACK],
    },
    Mutation {
        name: "summed-unknown-whole",
        package: Package::Core,
        breaks: "a group that knows no sum of a column asked for is given whole (RULES.md D4020)",
        file: "src/engine/rows/frozen/summarized.rs",
        original: "knows_sums(&e.summary, &summed) && ",
        replacement: "",
        integration: &[],
        unit: &[UNKNOWN],
    },
    Mutation {
        name: "summed-avg-uncounted",
        package: Package::Core,
        breaks: "AVG given a sum does not count its values (RULES.md D4020)",
        file: "src/functions/sum.rs",
        original: "self.count = self.count.saturating_add(i128::try_from(values).unwrap_or(i128::MAX));",
        replacement: "",
        integration: &[],
        unit: &[GIVEN],
    },
    Mutation {
        name: "summed-sum-dropped",
        package: Package::Core,
        breaks: "SUM given a sum does not add it (RULES.md D4020)",
        file: "src/functions/sum.rs",
        original: "    fn update_summed(&mut self, total: &Value, _values: usize) -> Result<()> {\n        self.update(total)",
        replacement: "    fn update_summed(&mut self, _total: &Value, _values: usize) -> Result<()> {\n        Ok(())",
        integration: &[],
        unit: &[GIVEN],
    },
    Mutation {
        name: "summed-count-with-nulls",
        package: Package::Core,
        breaks: "COUNT of a column given whole counts its nulls (RULES.md D4020)",
        file: COUNT,
        original: "(rows.saturating_sub(column.nulls), column)",
        replacement: "(rows, column)",
        integration: &[RANDOM, RAISE],
        unit: &[],
    },
    Mutation {
        name: "summed-none-summed",
        package: Package::Core,
        breaks: "SUM and AVG of a group of no value not null are given a sum of zero (RULES.md D4020)",
        file: COUNT,
        original: "(0, _) => Ok(()),",
        replacement: "(0, _) => state.update_summed(&Value::Exact(crate::value::Decimal::new(0, 0)), 0),",
        integration: &[RAISE],
        unit: &[],
    },
    Mutation {
        name: "summed-any-exact",
        package: Package::Core,
        breaks: "SUM and AVG of a column whose sums could raise are fed sums (RULES.md D4020, D1060)",
        file: COUNT,
        original: "&& super::typed::quiet(a, input, db)",
        replacement: "",
        integration: &[RAISE],
        unit: &[],
    },
];
