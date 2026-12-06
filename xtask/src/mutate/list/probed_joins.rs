//! The mutations of where index joins probe (RULES.md R-TEST-9, D3985,
//! D3989) cover a join of two tables never probing its first table's
//! index, an index join that ends its left's stream, the steps before it
//! read row by row, and a morsel's rows cut with no regard to its probes.

use super::{Mutation, Package};

/// The mutations of where index joins probe, in the order they run.
pub const PROBED_JOINS: [Mutation; 4] = [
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
        name: "index-join-ends-stream",
        package: Package::Core,
        breaks: "an index join is no step of its left's stream, so the operators over it run on the statement's thread (D3989)",
        file: "src/physical/parallel.rs",
        original: "return looped::probes_on_threads(plan).then(|| stream_in(left, db)).flatten();",
        replacement: "return looped::probes_on_threads(plan).then(|| stream_in(left, db)).flatten().filter(|_| false);",
        integration: &["parts::looped_parts::a_grouping_over_an_index_join_runs_in_its_part"],
        unit: &["physical::parallel::tests::an_index_join_a_worker_probes_alone_is_a_step_of_its_stream"],
    },
    Mutation {
        name: "index-join-head-by-row",
        package: Package::Core,
        breaks: "the steps before a pipeline's index join are read row by row, not by batch (D3989)",
        file: "src/exec/parallel/batched.rs",
        original: "read_by_batch(branches, db).filter(|by| by.head.is_some() && branches.len() == 1)",
        replacement: "read_by_batch(branches, db).filter(|by| by.head.is_some() && branches.len() == 0)",
        integration: &[],
        unit: &["exec::parallel::batched::tests::a_pipeline_is_read_by_batch_up_to_its_index_join"],
    },
    Mutation {
        name: "probe-work-none",
        package: Package::Core,
        breaks: "a morsel of a stream with index joins holds as many rows as one with none (D3989)",
        file: "src/physical/parallel/lateral.rs",
        original: "let probes = 1.0_f64 + super::looped::probe_work(plan, read, 0);",
        replacement: "let probes = 1.0_f64 + 0.0_f64 * super::looped::probe_work(plan, read, 0);",
        integration: &[],
        unit: &["physical::parallel::tests::a_stream_s_probes_cost_their_share_of_its_rows"],
    },
];
