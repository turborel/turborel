//! The mutations of the files a node keeps beside its database's own held
//! within STORAGE.MAX_BYTES (R-TEST-9, RULES.md D3425, D3426). Of the
//! server, a log node's groups counted and an append admitted before its
//! group takes it. Of replication, a plug-in's transfer staged through the
//! staging file system and a copy refused room left to wait.

use super::super::{Mutation, Package};

/// The server's test of a log node's groups under the limit.
const LOG_NODE: &str = "cluster::tests::storage::a_log_node_counts_its_groups_and_refuses_an_append_past_its_limit";
/// Replication's test of a plug-in's transfer under the limit.
const PLUGIN: &str = "processes::a_plugin_transfer_counts_its_staging_and_waits_for_room";
/// A plug-in's state transfer.
const PLUGIN_TRANSFER: &str = "replication/src/plugin/transfer.rs";

/// Each mechanism taken away, which its test must then fail.
pub const OUTSIDE_BOUNDS: [Mutation; 5] = [
    Mutation {
        name: "outside-log-groups-uncounted",
        package: Package::Server,
        breaks: "a log node's groups write outside the count, so their journals grow past the limit unseen (RULES.md D3425)",
        file: "server/src/cluster/logs.rs",
        original: "        let fs = self.db.counted_file_system(Arc::clone(&os))?;",
        replacement: "        let fs = Arc::clone(&os);",
        integration: &[],
        unit: &[LOG_NODE],
    },
    Mutation {
        name: "outside-append-unadmitted",
        package: Package::Server,
        breaks: "a log node takes an append whatever room its limit leaves (RULES.md D3425)",
        file: "server/src/cluster/logs.rs",
        original: "self.db.admit_outside(&dir, bytes).err()",
        replacement: "self.db.admit_outside(&dir, bytes.min(0)).err()",
        integration: &[],
        unit: &[LOG_NODE],
    },
    Mutation {
        name: "outside-plugin-staging-uncounted",
        package: Package::Replication,
        breaks: "a plug-in's transfer stages through the plain file system, counted only as the database next opens (RULES.md D3426)",
        file: "replication/src/plugin/node.rs",
        original: "db.staging_file_system(db.file_system()?)?",
        replacement: "db.file_system()?",
        integration: &[PLUGIN],
        unit: &[],
    },
    Mutation {
        name: "outside-plugin-room-fails",
        package: Package::Replication,
        breaks: "a plug-in's copy refused room fails, halting the driver, rather than waiting (RULES.md D3426)",
        file: PLUGIN_TRANSFER,
        original: "                if !refused_for_room(&e) {",
        replacement: "                if refused_for_room(&e) || e.code != Code::Resources {",
        integration: &[PLUGIN],
        unit: &[],
    },
    Mutation {
        name: "outside-plugin-room-no-wait",
        package: Package::Replication,
        breaks: "a plug-in's copy refused room asks again at once, as for an answer lost (RULES.md D3426)",
        file: PLUGIN_TRANSFER,
        original: "                self.waited = (0, ROOM_WAIT_TICKS);",
        replacement: "                self.waited = (0, ASK_AGAIN_TICKS.min(ROOM_WAIT_TICKS));",
        integration: &[PLUGIN],
        unit: &[],
    },
];
