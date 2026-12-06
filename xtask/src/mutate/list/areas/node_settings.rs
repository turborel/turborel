//! The mutations of the node's own settings on every member of a replica
//! group (R-TEST-9, RULES.md D3320, D3321, D4070). Of the program, the
//! node's settings of the default's file, or of a database served beside
//! it, deferred until the member serves as primary, as every other is. A
//! follower's database settings set at start, a standby's never logged, and
//! a reload setting the database's while its group holds it. Of the core,
//! the node's values not carried over a reopen in place, or only those set,
//! so a value put back to its default since returns.

use super::super::{Mutation, Package};

/// The program's test of a group started from its files.
const STARTED: &str = "node_settings::every_member_takes_its_nodes_settings_from_its_file";
/// The program's test of a database served beside the default.
const SERVED: &str = "databases::replicated::a_served_database_replicates_on_its_own";
/// The reopen in place.
const REOPEN: &str = "src/db/standby/reopen.rs";
/// The program's test of a follower and a standby given the database's
/// settings.
const FOLLOWED: &str = "cluster::followed::a_follower_and_a_standby_leave_the_databases_settings_to_the_log";
/// The program's test of a reload while the group holds the database.
const RELOADED: &str = "held::tests::a_reload_leaves_a_followers_database_settings_to_its_log";
/// The values carried over.
const CARRIED: &str = "src/settings/node.rs";
/// The core's test of a deposition.
const DEPOSED: &str = "node_settings_kept::a_deposed_database_keeps_its_nodes_settings";
/// The core's test of a state transfer.
const TRANSFERRED: &str = "node_settings_kept::a_state_transfer_keeps_the_nodes_settings";
/// The core's test of a regroup.
const REGROUPED: &str = "node_settings_kept::a_regroup_keeps_the_nodes_settings";

/// Each mechanism taken away, which its test must then fail.
pub const NODE_SETTINGS: [Mutation; 7] = [
    Mutation {
        name: "node-settings-deferred",
        package: Package::Turboreld,
        breaks: "a backup holds the node's settings of its file until it serves, so it runs with no cap (RULES.md D3320)",
        file: "turboreld/src/opening.rs",
        original: "late.iter().partition(|g| crate::of_the_node(db, &g.name));",
        replacement: "late.iter().partition(|g| g.name.is_empty());",
        integration: &[STARTED],
        unit: &[],
    },
    Mutation {
        name: "node-settings-served-deferred",
        package: Package::Turboreld,
        breaks: "a database served beside the default holds its file's node settings until it serves (RULES.md D3320)",
        file: "turboreld/src/served.rs",
        original: "late.into_iter().partition(|g| crate::of_the_node(db, &g.name));",
        replacement: "late.into_iter().partition(|g| g.name.is_empty());",
        integration: &[SERVED],
        unit: &[],
    },
    Mutation {
        name: "follower-settings-set-at-start",
        package: Package::Turboreld,
        breaks: "a follower sets the database's settings given at start, refused, and exits (RULES.md D4070)",
        file: "turboreld/src/opening.rs",
        original: "if let Some(cluster::Node::Follower(follower)) = &self.cluster {",
        replacement: "if let Some(cluster::Node::Follower(follower)) = &self.cluster && follower.tick().is_zero() {",
        integration: &[FOLLOWED],
        unit: &[],
    },
    Mutation {
        name: "standby-never-writes",
        package: Package::Turboreld,
        breaks: "a standby that took its range never logs the database's settings given at start (RULES.md D4070)",
        file: "server/src/cluster/follower.rs",
        original: "                Some(true)\n",
        replacement: "                Some(false)\n",
        integration: &[FOLLOWED],
        unit: &[],
    },
    Mutation {
        name: "reload-sets-held",
        package: Package::Turboreld,
        breaks: "a reload sets the database's settings of a follower or backup, refused and told at each SIGHUP (RULES.md D4070)",
        file: "turboreld/src/held.rs",
        original: "own.filter(|h| !held || crate::of_the_node(&self.db, h));",
        replacement: "own.filter(|h| !held || !h.is_empty());",
        integration: &[FOLLOWED],
        unit: &[RELOADED],
    },
    Mutation {
        name: "node-settings-not-carried",
        package: Package::Core,
        breaks: "a reopen in place takes the node's values of the first opening, losing those set since (RULES.md D3321)",
        file: REOPEN,
        original: "        fresh.settings.take_node_values(&current.settings);\n",
        replacement: "",
        integration: &[DEPOSED, TRANSFERRED, REGROUPED],
        unit: &[],
    },
    Mutation {
        name: "node-settings-carry-set",
        package: Package::Core,
        breaks: "a reopen carries a node's value only where one is set, so one put back to its default returns (RULES.md D3321)",
        file: CARRIED,
        original: ".zip(&from.values).filter(|(d, _)| d.node)",
        replacement: ".zip(&from.values).filter(|(d, v)| d.node && v.is_some())",
        integration: &[DEPOSED],
        unit: &[],
    },
];
