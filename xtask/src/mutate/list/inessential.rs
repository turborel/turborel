//! Mutations of conjuncts that can raise an error planned as any other
//! (RULES.md R-TEST-9, D15) cover an index chosen beside one, a hash join
//! on the equalities beside one, and a subquery of existence made a semi
//! join though its correlated conjuncts can raise. Others cover the
//! filters of two search conditions, which stay apart while the upper can
//! raise, a view's SELECT list evaluated of each row, a period
//! predicate's bounds made columns, which a join keys, and a LEFT join run
//! in parallel padding its rows to its right's width though the right
//! gives no row, with a vector of each of the right's columns.

use super::{Mutation, Package};

/// Each mechanism broken alone, and the tests that fail.
pub const INESSENTIAL: [Mutation; 8] = [
    Mutation {
        name: "inessential-index-refused",
        package: Package::Core,
        breaks: "a filter with a conjunct that can raise reads its table whole, no index chosen by its other conjuncts",
        file: "src/physical/access.rs",
        original: "        let (mut compared, ors) = comparisons_of(conds, known, (self.values, self.raising));",
        replacement: "        let (mut compared, ors) = comparisons_of(if conds.iter().any(Cond::can_raise) { &[] } else { conds }, known, (self.values, self.raising));",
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
        original: "        if outer.can_raise() && !raises_of_no_row(outer) {\n            return None;\n        }",
        replacement: "        if outer.can_raise() && outer.has_subquery() && !raises_of_no_row(outer) {\n            return None;\n        }",
        integration: &["planning::pushed_having_is_not_evaluated_on_rows_where_removed", "planning::safe_filters_are_still_merged"],
        unit: &[],
    },
    Mutation {
        name: "inessential-projection-passed",
        package: Package::Core,
        breaks: "a filter goes below a projection that can raise, so a view's SELECT list is evaluated of fewer rows",
        file: "src/optimizer/views.rs",
        original: "        if exprs.iter().any(Expr::can_raise) || !exprs.iter().all(expr_pure) {",
        replacement: "        if !exprs.iter().all(expr_pure) {",
        integration: &["assertion_forms::a_change_raises_what_the_whole_check_raises_6_5"],
        unit: &["optimizer::views::tests::filters_go_below_projections_that_raise_nothing"],
    },
    Mutation {
        name: "inessential-period-bounds-left",
        package: Package::Core,
        breaks: "a period predicate's bounds of one operand are not made its columns, so its equalities key no join",
        file: "src/optimizer/hoisting/found.rs",
        original: "        self.any = self.periods && period(&c);",
        replacement: "        self.any = false && period(&c);",
        integration: &["range_joins::periods::each_period_predicate_joins_as_the_nested_loop_8_20"],
        unit: &[],
    },
    Mutation {
        name: "inessential-empty-right-narrowed",
        package: Package::Core,
        breaks: "a LEFT join run in parallel whose right gives no row pads its rows to its keys' reach, not to the right's width",
        file: "src/exec/parallel/probe.rs",
        original: "    rows.first().map(Vec::len).or(wide).unwrap_or_else(past_keys)",
        replacement: "    rows.first().map(Vec::len).unwrap_or_else(past_keys)",
        integration: &["inessential::widths::a_left_join_in_parts_pads_to_its_rights_width"],
        unit: &[],
    },
    Mutation {
        name: "inessential-empty-right-unvectored",
        package: Package::Core,
        breaks: "a built right operand of no row holds no vectors, so a LEFT join's rows of nulls lack the right's columns",
        file: "src/exec/batch/joined/shared.rs",
        original: "        if right.rows == 0 && right.columns.len() < columns.len() {",
        replacement: "        if right.rows == 1 && right.columns.len() < columns.len() {",
        integration: &["inessential::padded::rows_a_left_join_pads_in_parts_are_read_as_alone"],
        unit: &[],
    },
];
