//! The mutations of a replica's liveness (RULES.md R-TEST-9, D1423,
//! D1425, D1429). A driver steps each frame after the ticks due before it
//! arrived, its database's work runs on a job apart from its inputs, and
//! one whose journal failed is started again from its files, as is a
//! primary whose database stopped taking changes (D1618), unless a change
//! of members it appended will open its database again (D2941).

use super::super::{Mutation, Package};

/// Each mechanism of a replica's liveness taken away, which its test must
/// then fail.
pub const LIVENESS: [Mutation; 8] = [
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
        original: "        let moved = self.driver.move_inputs();",
        replacement: "        let moved = self.driver.turn(db);",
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
    Mutation {
        name: "stopped-primary-serves-on",
        package: Package::Replication,
        breaks: "a primary whose database stopped taking changes serves on, refusing every change, a group with no writer (RULES.md D1618)",
        file: "replication/src/driver/job.rs",
        original: "        self.driver.halt_stopped(db.log_failure());",
        replacement: "        self.driver.halt_stopped(None);",
        integration: &["stuck::a_primary_whose_changes_stopped_as_a_hand_over_failed_is_started_again"],
        unit: &[],
    },
    Mutation {
        name: "connection-lost-told-as-io",
        package: Package::Core,
        breaks: "a change after a record refused as a connection lost is refused as an I/O error, which no client connects again after (RULES.md D1618)",
        file: "src/txn/logging.rs",
        original: "            return Err(match kept.filter(|e| e.code == Code::Connection) {",
        replacement: "            return Err(match kept.filter(|_| false) {",
        integration: &[],
        unit: &["txn::tests::a_change_after_a_sync_refused_as_a_connection_lost_is_refused_so"],
    },
    Mutation {
        name: "stopped-plugin-primary-serves-on",
        package: Package::Replication,
        breaks: "a primary of host plug-ins, which no remake starts again, whose database stopped taking changes serves on, its node never stopped (RULES.md D1618, D270)",
        file: "replication/src/driver/job.rs",
        original: "        self.driver.halt_stopped(db.log_failure());",
        replacement: "        self.driver.halt_stopped(db.log_failure().filter(|_| self.remake.is_some()));",
        integration: &["stuck::a_primary_of_host_plugins_whose_changes_stopped_stops_its_node"],
        unit: &[],
    },
    Mutation {
        name: "reconfiguring-primary-halted",
        package: Package::Replication,
        breaks: "a primary whose database stopped taking changes as its change of members waits is halted, opened again twice and its view changed (RULES.md D2941)",
        file: "replication/src/driver/restart.rs",
        original: "        let waiting = matches!(core.handed, super::Handed::Waiting) || core.reconfigured.is_some();",
        replacement: "        let waiting = matches!(core.handed, super::Handed::Waiting) || core.reconfigured.is_some_and(|_| false);",
        integration: &["stuck::a_primary_whose_changes_stopped_as_it_reconfigures_is_not_halted"],
        unit: &[],
    },
];
