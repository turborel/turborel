//! The mutations of a checkpoint due by time (RULES.md R-TEST-9, D3960)
//! cover the period never coming due, an idle database taking one each
//! period, and a still database's checkpoint thread never asked to look.

use super::super::{Mutation, Package};

/// The unit test of when the period comes due.
const BOUND: &str = "db::checkpoint::due::tests::due_by_time_on_each_side_of_the_bound";

/// Each mechanism of the checkpoints' period broken alone, and the tests
/// that fail.
pub const CHECKPOINT_PERIOD: [Mutation; 3] = [
    Mutation {
        name: "checkpoint-period-never",
        package: Package::Core,
        breaks: "CHECKPOINT.AFTER_MS never brings a checkpoint, so a load with the other bounds raised holds its log until the disk is full",
        file: "src/db/checkpoint/due.rs",
        original: "    if period_ms <= 0 || !logged() {",
        replacement: "    if true {",
        integration: &["checkpoint_phases::period::a_checkpoint_comes_due_by_time"],
        unit: &[BOUND],
    },
    Mutation {
        name: "checkpoint-period-idle",
        package: Package::Core,
        breaks: "a database that logs nothing takes a checkpoint each period, its own record counted as logged",
        file: "src/db/checkpoint/due.rs",
        original: "    if period_ms <= 0 || !logged() {",
        replacement: "    if period_ms <= 0 {",
        integration: &["checkpoint_phases::period::a_still_database_takes_its_checkpoint_by_time"],
        unit: &[BOUND],
    },
    Mutation {
        name: "checkpoint-period-unwoken",
        package: Package::Core,
        breaks: "a database gone still after it logged takes no checkpoint by time, as no transaction ends to find the period over",
        file: "src/db/checkpoint/due.rs",
        original: "            self.request_checkpoint_after(left);",
        replacement: "            let _ = left;",
        integration: &["checkpoint_phases::period::a_still_database_takes_its_checkpoint_by_time"],
        unit: &[],
    },
];
