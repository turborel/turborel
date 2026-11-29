//! The mutations of a replica's liveness (RULES.md R-TEST-9, D1423,
//! D1425). A driver steps each frame after the ticks due before it
//! arrived, and its database's work runs on a job apart from its inputs.

use super::super::{Mutation, Package};

/// Each fix of issue 72's view changes under load, taken back, which its
/// test must then fail.
pub const LIVENESS: [Mutation; 2] = [
    Mutation {
        name: "frames-before-every-tick",
        package: Package::Replication,
        breaks: "a driver steps every frame before every tick, so a replica's own pause counts as its primary's silence",
        file: "replication/src/driver.rs",
        original: "            let early = self.ticker.take_before(arrived);",
        replacement: "            let early = {\n                let _unused = arrived;\n                0\n            };",
        integration: &["liveness::a_replica_paused_while_its_primary_is_heard_keeps_its_view"],
        unit: &[],
    },
    Mutation {
        name: "database-work-on-the-inputs-job",
        package: Package::Replication,
        breaks: "the job moving a driver's inputs on also carries out its database's work, so a long reopen stops its ticks",
        file: "replication/src/driver/job.rs",
        original: "        self.driver.move_on()?;",
        replacement: "        self.driver.turn(db)?;",
        integration: &["liveness::a_drivers_database_work_is_its_own_job"],
        unit: &[],
    },
];
