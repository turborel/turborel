//! The mutations of the node's own settings on every member of a replica
//! group (R-TEST-9, RULES.md D3320, D3321, D4070). Of the program, the
//! node's settings of the default's file, or of a database served beside
//! it, deferred until the member serves as primary, as every other is. A
//! standby's range never given its owner. The settings of where and how
//! the server takes connections not the node's, so one rides the log to
//! another node, a range not given the default the files `tls init` wrote
//! give the node, and those files not taken as the node starts (RULES.md
//! D4103, D4105, D4125). Of the core, the node's values not carried over a
//! reopen in place, or only those set, so a value put back to its default
//! since returns, and a node's value an older build logged taken from the
//! log or an image (D4104). The start work a member's service ending
//! failed never done again (D4281).

use super::super::{Mutation, Package};

/// The program's test of a group started from its files.
const STARTED: &str = "node_settings::every_member_takes_its_nodes_settings_from_its_file";
/// The program's test of a database served beside the default.
const SERVED: &str = "databases::replicated::a_served_database_replicates_on_its_own";
/// The reopen in place.
const REOPEN: &str = "src/db/standby/reopen.rs";
/// The program's test of a follower and a standby given the database's
/// settings.
const FOLLOWED: &str = "cluster::followed::a_follower_and_a_standby_give_their_default_range_the_settings_given_at_start";
/// The program's test of a reload while the group holds the database.
const RELOADED: &str = "held::tests::a_reload_takes_a_followers_node_settings";
/// The program's test that every setting a reload takes is the node's.
const RETAKEN: &str = "held::tests::every_setting_a_reload_takes_is_the_nodes";
/// The core's test of a node's value an older build logged.
const LOGGED: &str = "settings::a_node_setting_an_older_build_logged_is_the_nodes_own";
/// The server's test of a standby that took its range, its port set.
const STANDBY: &str = "cluster::tests::closed::a_standby_that_took_its_range_serves_a_client_naming_it";
/// The values carried over.
const CARRIED: &str = "src/settings/node.rs";
/// The core's test of a deposition.
const DEPOSED: &str = "node_settings_kept::a_deposed_database_keeps_its_nodes_settings";
/// The core's test of a state transfer.
const TRANSFERRED: &str = "node_settings_kept::a_state_transfer_keeps_the_nodes_settings";
/// The core's test of a regroup.
const REGROUPED: &str = "node_settings_kept::a_regroup_keeps_the_nodes_settings";

/// Each mechanism taken away, which its test must then fail.
pub const NODE_SETTINGS: [Mutation; 12] = [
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
        name: "standby-never-writes",
        package: Package::Turboreld,
        breaks: "a standby that took its range never makes the owner of its range (RULES.md D4070, D4125)",
        file: "server/src/cluster/follower.rs",
        original: "                Some(true)\n",
        replacement: "                Some(false)\n",
        integration: &[FOLLOWED],
        unit: &[],
    },
    Mutation {
        name: "node-settings-not-carried",
        package: Package::Core,
        breaks: "a reopen in place takes the node's values of the first opening, losing those set since (RULES.md D3321)",
        file: "src/db/database/service.rs",
        original: "        state.settings.take_node_values(&now.settings);\n",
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
    Mutation {
        name: "server-port-logged",
        package: Package::Server,
        breaks: "SERVER.PORT, HOST and SOCKET are the database's, so a writer's port rides the range's log to a standby (RULES.md D4103)",
        file: "server/src/settings.rs",
        original: "    Definition { seen_by: SeenBy::Owner, ..node(name, kind, default, doc) }",
        replacement: "    Definition { seen_by: SeenBy::Owner, ..setting(name, kind, default, Effect::Start, doc) }",
        integration: &["settings::the_servers_settings_are_the_databases"],
        unit: &[STANDBY],
    },
    Mutation {
        name: "tls-file-logged",
        package: Package::Turboreld,
        breaks: "the files of TLS are the database's, so a reload refuses the client CA on a follower and a writer's reaches it (RULES.md D4103)",
        file: "server/src/settings.rs",
        original: "    Definition { seen_by: SeenBy::Operator, ..own(file) }",
        replacement: "    Definition { seen_by: SeenBy::Operator, ..file }",
        integration: &[FOLLOWED],
        unit: &[RELOADED, RETAKEN],
    },
    Mutation {
        name: "tls-init-not-taken",
        package: Package::Turboreld,
        breaks: "a server over a database `tls init` certified starts without TLS, its files taken by nothing (RULES.md D4105)",
        file: "turboreld/src/certificates.rs",
        original: "    if !(chain.is_file() && key.is_file()) {",
        replacement: "    if !(chain.is_file() && key.is_file()) || chain.exists() {",
        integration: &["subcommands::tls_init_lets_the_first_connection_verify_the_server"],
        unit: &[],
    },
    Mutation {
        name: "node-setting-replayed",
        package: Package::Core,
        breaks: "a node's value an older build logged is replayed from the log or taken from an image over the node's own (RULES.md D4104)",
        file: CARRIED,
        original: "        if self.key(name).and_then(|key| self.definition(key)).is_some_and(|d| d.node) {",
        replacement: "        if self.key(name).and_then(|key| self.definition(key)).is_some_and(|d| d.node && d.name.is_empty()) {",
        integration: &[LOGGED],
        unit: &[],
    },
    Mutation {
        name: "node-setting-pending-kept",
        package: Package::Core,
        breaks: "a node's value an older build logged, replayed before its setting is declared, is taken as it is declared (RULES.md D4104)",
        file: "src/settings.rs",
        original: "        let earlier = earlier.filter(|_| !definition.node);\n",
        replacement: "",
        integration: &[LOGGED],
        unit: &[],
    },
    Mutation {
        name: "range-node-default-not-given",
        package: Package::Server,
        breaks: "a range is not given the default of a node's setting the program gives, so its links lack the certificate `tls init` wrote (RULES.md D4125, D4105)",
        file: "server/src/cluster/ranged.rs",
        original: "                if listed.definition.node && !same(&own.value, &listed.value) {",
        replacement: "                if listed.definition.name.is_empty() && !same(&own.value, &listed.value) {",
        integration: &[],
        unit: &["cluster::tests::ranged::a_range_takes_the_nodes_own_settings_of_how_it_serves"],
    },
    Mutation {
        name: "start-work-lost-with-its-service",
        package: Package::Turboreld,
        breaks: "the settings given at start and the owner fail for good when a view change ends the service they ran in, lost until the node restarts (RULES.md D4281)",
        file: "turboreld/src/users.rs",
        original: "                Err(_) if (writing.writes)() != Some(true) => {}",
        replacement: "                Err(_) if false => {}",
        integration: &[],
        unit: &["users::tests::start_work_failed_as_the_service_ended_is_done_once_it_serves_again"],
    },
];
