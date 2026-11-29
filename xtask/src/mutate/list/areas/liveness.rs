//! The mutations of a replica's liveness (RULES.md R-TEST-9, D1423,
//! D1425, D1429). A driver steps each frame after the ticks due before it
//! arrived, its database's work runs on a job apart from its inputs, and
//! one whose journal failed is started again from its files.

use super::super::{Mutation, Package};

/// Each fix of issue 72's view changes under load and wedged replicas, taken back, which its
/// test must then fail.
pub const LIVENESS: [Mutation; 4] = [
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
    Mutation {
        name: "journal-failure-for-good",
        package: Package::Replication,
        breaks: "a driver whose journal failed of I/O is never started again, so a full disk wedges its replica until its node restarts",
        file: "replication/src/driver/restart.rs",
        original: "        if failed.code != Code::Io {",
        replacement: "        if failed.code == Code::Io {",
        integration: &["restart::a_replica_whose_journal_failed_serves_again_once_it_writes"],
        unit: &[],
    },
    Mutation {
        name: "removal-told-before-retired",
        package: Package::Replication,
        breaks: "a replica is told removed, and its server logs it so, before its database is retired (RULES.md D1431)",
        file: "replication/src/driver/effects.rs",
        original: "        if matches!(event, ReplicaEvent::Removed) && !self.retired {",
        replacement: "        if false && matches!(event, ReplicaEvent::Removed) && !self.retired {",
        integration: &["driver::a_replica_is_told_removed_only_once_its_database_is_retired"],
        unit: &[],
    },
];
