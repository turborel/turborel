//! Mutations of conjuncts that can raise an error planned as any other
//! (RULES.md R-TEST-9, D15) cover an index chosen beside one, a hash join
//! on the equalities beside one, and a subquery of existence made a semi
//! join though its correlated conjuncts can raise. One more covers the
//! filters of two search conditions, which stay apart while the upper can
//! raise.

use super::{Mutation, Package};

/// Each mechanism broken alone, and the tests that fail.
pub const INESSENTIAL: [Mutation; 4] = [
    Mutation {
        name: "inessential-index-refused",
        package: Package::Core,
        breaks: "a filter with a conjunct that can raise reads its table whole, no index chosen by its other conjuncts",
        file: "src/physical/access.rs",
        original: "        let (compared, ors) = comparisons_of(conds, known, (self.values, self.raising));",
        replacement: "        let (compared, ors) = comparisons_of(if conds.iter().any(Cond::can_raise) { &[] } else { conds }, known, (self.values, self.raising));",
        integration: &["inessential::an_index_is_read_though_another_conjunct_can_raise"],
        unit: &[],
    },
    Mutation {
        name: "inessential-hash-join-refused",
        package: Package::Core,
        breaks: "a join whose condition can raise is no hash join on its equalities",
        file: "src/physical/join.rs",
        original: "        let (keys, rest) = keyed(super::range::expanded_periods(conjuncts), width);\n        if keys.is_empty() {",
        replacement: "        let (keys, rest) = keyed(super::range::expanded_periods(conjuncts), width);\n        if keys.is_empty() || cond.can_raise() {",
        integration: &["joins::a_condition_that_can_raise_is_a_hash_join"],
        unit: &[],
    },
    Mutation {
        name: "inessential-semi-join-refused",
        package: Package::Core,
        breaks: "a subquery of existence whose correlated conjuncts can raise stays nested, no semi join made directly",
        file: "src/optimizer/unnesting/semi.rs",
        original: "    if !plain || raises || !pure || (direct.is_none() && pure::plan_raises(&sub.plan, ctx)) {",
        replacement: "    if !plain || raises || !pure || pure::plan_raises(&sub.plan, ctx) {",
        integration: &["inessential::existence_of_a_raising_subquery_is_a_semi_join"],
        unit: &[],
    },
    Mutation {
        name: "inessential-filters-merged",
        package: Package::Core,
        breaks: "a filter that can raise is merged with the filter of another search condition below it, so evaluated of rows that one removes",
        file: "src/optimizer.rs",
        original: "        if outer.can_raise() {\n            return None;\n        }",
        replacement: "        if outer.can_raise() && outer.has_subquery() {\n            return None;\n        }",
        integration: &["planning::pushed_having_is_not_evaluated_on_rows_where_removed", "planning::safe_filters_are_still_merged"],
        unit: &[],
    },
];
