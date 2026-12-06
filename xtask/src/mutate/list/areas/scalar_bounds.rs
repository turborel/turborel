//! The mutations of a key bounded by a run-time constant (RULES.md
//! R-TEST-9, D4110 to D4113). They cover a correlated subquery taken as
//! one, an equal key's, a single bound's and a range's high bound's value
//! left unplaced, a null value placed as a bound, the scan opening with no
//! value placed, a scan of one read as a point read, a WHERE of one kept
//! above a join's ON, and a band of two estimated as two bounds apart.

use super::super::{Mutation, Package};

/// The mutations of run-time bounds, in the order they run.
pub const SCALAR_BOUNDS: [Mutation; 9] = [
    Mutation {
        name: "run-bound-correlated",
        package: Package::Core,
        breaks: "a correlated subquery is taken as a run-time constant, as though it had one value for the statement",
        file: "src/logical/run.rs",
        original: "        Expr::Subquery(s, _) => s.outer.is_empty(),",
        replacement: "        Expr::Subquery(..) => true,",
        integration: &[],
        unit: &["logical::run::tests::run_constants_are_uncorrelated_subqueries_shifted"],
    },
    Mutation {
        name: "run-bound-equal-unplaced",
        package: Package::Core,
        breaks: "a key column held equal to a run-time constant keeps the null placed for it, so its probe finds no row",
        file: "src/physical/access/keys.rs",
        original: "        held.runs.extend(c.run_at(Place::Key(held.equal.len())));\n",
        replacement: "",
        integration: &[
            "order_entry_plans::scalar_bounds::each_operator_keeps_the_rows_a_filter_keeps",
            "order_entry_plans::scalar_bounds::a_whole_key_equal_to_a_subquery_finds_its_row",
        ],
        unit: &[],
    },
    Mutation {
        name: "run-bound-one-unplaced",
        package: Package::Core,
        breaks: "a key column bounded on one side by a run-time constant keeps the null placed for it",
        file: "src/physical/access/keys.rs",
        original: "        runs.extend(c.run_at(Place::Key(fixed)));\n",
        replacement: "",
        integration: &["order_entry_plans::scalar_bounds::each_operator_keeps_the_rows_a_filter_keeps"],
        unit: &[],
    },
    Mutation {
        name: "run-bound-high-unplaced",
        package: Package::Core,
        breaks: "a range bounded by two run-time constants places its low bound alone, its high a null",
        file: "src/physical/access/keys.rs",
        original: "        runs.extend(lo_c.run_at(Place::Low).into_iter().chain(hi_c.run_at(Place::High)));",
        replacement: "        runs.extend(lo_c.run_at(Place::Low));",
        integration: &["order_entry_plans::scalar_bounds::stock_level_counts_as_written_with_the_value"],
        unit: &[],
    },
    Mutation {
        name: "run-bound-null-placed",
        package: Package::Core,
        breaks: "a null run-time constant is placed as a bound, so its scan reads rows no comparison with a null keeps",
        file: "src/exec/scan/ran.rs",
        original: "        if value.is_null() {\n            return Ok(None);\n        }\n",
        replacement: "",
        integration: &["order_entry_plans::scalar_bounds::each_operator_keeps_the_rows_a_filter_keeps"],
        unit: &[],
    },
    Mutation {
        name: "run-bound-unran",
        package: Package::Core,
        breaks: "an index scan opens with its run-time constants unevaluated, the nulls standing for them its bounds",
        file: "src/exec/scan.rs",
        original: "    let probe = match slotted(probe, &slots, db).and_then(|probe| ran(probe, &runs, db, tx)) {",
        replacement: "    let probe = match slotted(probe, &slots, db).map(Some) {",
        integration: &["order_entry_plans::scalar_bounds::stock_level_counts_as_written_with_the_value"],
        unit: &[],
    },
    Mutation {
        name: "run-bound-point-read",
        package: Package::Core,
        breaks: "a scan of a whole unique key held equal to a run-time constant is kept as a point read, which places no run-time constant",
        file: "src/physical/kept.rs",
        original: "            runs.is_empty() && st.catalog.index(index).is_some_and(|ix| ix_is_point(ix) && whole_key(probe, ix.columns.len()))",
        replacement: "            st.catalog.index(index).is_some_and(|ix| ix_is_point(ix) && whole_key(probe, ix.columns.len()))",
        integration: &["order_entry_plans::scalar_bounds::a_whole_key_equal_to_a_subquery_finds_its_row"],
        unit: &[],
    },
    Mutation {
        name: "run-bound-unmerged",
        package: Package::Core,
        breaks: "a WHERE whose only errors are a run-time constant's stays above a join's ON, so no scan below takes its bounds",
        file: "src/optimizer.rs",
        original: "        if outer.can_raise() && !raises_of_no_row(outer) {",
        replacement: "        if outer.can_raise() {",
        integration: &["order_entry_plans::scalar_bounds::stock_level_reads_a_range_bounded_by_a_subquery"],
        unit: &[],
    },
    Mutation {
        name: "run-bound-band-unseen",
        package: Package::Core,
        breaks: "two run-time bounds a constant apart keep the share two unrelated bounds keep, so a narrow range is taken for a wide one",
        file: "src/physical/access/keys.rs",
        original: "band(lo_c, hi_c, known).unwrap_or_else(|| (a + b - 1.0_f64).max(a * b))",
        replacement: "(a + b - 1.0_f64).max(a * b)",
        integration: &["order_entry_plans::scalar_bounds::stock_level_reads_a_range_bounded_by_a_subquery"],
        unit: &[],
    },
];
