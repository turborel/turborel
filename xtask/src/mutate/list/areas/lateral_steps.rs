//! The mutations of a lateral derived table's query planned once with
//! slots and run as a step of a part cut by outer rows (RULES.md R-TEST-9,
//! D1605). A query is planned once only if every expression is calm, a
//! call deterministic and no routine invoked. A query probing an index by
//! an outer value is keyed. A part
//! with the step streams its outer rows, and EXPLAIN says how it is cut.
//! A member is sent the step whole, and no grouping it cannot run alone.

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
        name: "lateral-routine-calm",
        package: Package::Core,
        breaks: "a routine invoked is calm, so a lateral query that invokes one is planned once",
        file: "src/physical/nodes/lateral.rs",
        original: "        Expr::Subquery(..) | Expr::Invoked(_) | Expr::NextValue(_) | Expr::Outer(..) | Expr::Domain(..) => false,",
        replacement: "        Expr::Invoked(_) => true,\n        Expr::Subquery(..) | Expr::NextValue(_) | Expr::Outer(..) | Expr::Domain(..) => false,",
        integration: &["parts::lateral_parts::a_lateral_invoking_a_routine_stays_on_the_statement_thread"],
        unit: &["physical::nodes::lateral::tests::a_lateral_query_is_planned_once_only_if_pure_and_of_plain_nodes"],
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
        original: "out.push((\"\", Some(if lateral.keyed { NULL_KEYS } else { \"\" })));",
        replacement: "out.push((\"\", Some(\"\")));",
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
];
