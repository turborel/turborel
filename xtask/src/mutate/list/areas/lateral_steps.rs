//! The mutations of a lateral derived table's query planned once with
//! slots and run as a step of a part cut by outer rows (RULES.md R-TEST-9,
//! D1605). A query is planned once only if every expression is calm, a
//! call deterministic and no routine invoked. A query probing an index by
//! an outer value is keyed. A part
//! with the step streams its outer rows, and EXPLAIN says how it is cut.
//! A member is sent the step whole, its list of rows settled to their
//! values, and no grouping it cannot run alone.

use super::super::{Mutation, Package};

/// Each mechanism of a lateral step taken away, which its test must then
/// fail.
pub const LATERAL_STEPS: [Mutation; 7] = [
    Mutation {
        name: "lateral-call-any",
        package: Package::Core,
        breaks: "a call of a function whose result may change is calm, so a worker runs it",
        file: "src/physical/nodes/lateral.rs",
        original: "        Expr::Call(f, _) => f.0.deterministic(),",
        replacement: "        Expr::Call(..) => true,",
        integration: &[],
        unit: &["physical::nodes::lateral::tests::an_expression_is_calm_only_of_row_slots_and_deterministic_calls"],
    },
    Mutation {
        name: "lateral-probe-unkeyed",
        package: Package::Core,
        breaks: "a query probing an index by an outer value is not keyed, so a null of it is placed in the probe",
        file: "src/physical/nodes/lateral.rs",
        original: "        return !slots.is_empty();",
        replacement: "        return false;",
        integration: &["parts::lateral_parts::a_lateral_probe_per_row_gives_the_rows_it_gives_alone"],
        unit: &["physical::nodes::lateral::tests::a_query_probing_by_an_outer_value_is_keyed"],
    },
    Mutation {
        name: "lateral-not-streamed",
        package: Package::Core,
        breaks: "a lateral step is no step of a part, so its query runs on the statement's thread alone",
        file: "src/physical/parallel.rs",
        original: "        return lateral::stream(u, db);",
        replacement: "        return None;",
        integration: &["parts::lateral_parts::a_lateral_nearest_read_per_row_gives_the_rows_it_gives_alone"],
        unit: &[],
    },
    Mutation {
        name: "lateral-null-keys-unshown",
        package: Package::Core,
        breaks: "EXPLAIN does not say a keyed step's rows of null keys run on the statement's node",
        file: "src/physical/shown/cuts.rs",
        original: "out.push((\"\", Some(if lateral.keyed { NULL_KEYS } else { \"\" }), false));",
        replacement: "out.push((\"\", Some(\"\"), false));",
        integration: &["parts::lateral_parts::a_lateral_probe_per_row_gives_the_rows_it_gives_alone"],
        unit: &[],
    },
    Mutation {
        name: "lateral-keyed-unsent",
        package: Package::Core,
        breaks: "a member is told a keyed step is not keyed, and the other way",
        file: "src/spread/fragment/plan/lateral.rs",
        original: "        self.flag(lateral.keyed);",
        replacement: "        self.flag(!lateral.keyed);",
        integration: &[],
        unit: &["spread::fragment::tests::lateral::a_lateral_step_is_read_back"],
    },
    Mutation {
        name: "lateral-distinct-sent",
        package: Package::Core,
        breaks: "a lateral query's DISTINCT set function is sent to a member as a plain one",
        file: "src/spread/fragment/plan/lateral.rs",
        original: "            if !simple || self.db.functions.standard(&agg.func).is_none() {",
        replacement: "            if self.db.functions.standard(&agg.func).is_none() {",
        integration: &[],
        unit: &["spread::fragment::tests::lateral::what_a_member_cannot_run_of_a_lateral_step_keeps_the_part_home"],
    },
    Mutation {
        name: "lateral-list-unsettled",
        package: Package::Core,
        breaks: "a lateral step's list of rows is sent unsettled, so a kept plan's slots in it keep the part home",
        file: "src/spread/fragment/built.rs",
        original: "    Ok(Plan::Values { rows: crate::exec::constants(rows, (db, tx))?, detail: detail.clone() })",
        replacement: "    Ok(Plan::Values { rows: rows.clone(), detail: detail.clone() })",
        integration: &[],
        unit: &["spread::fragment::tests::lateral::a_lateral_steps_list_of_slots_goes_settled_to_their_values"],
    },
];
