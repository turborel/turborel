//! The mutations of who sees what tells how the node is laid out (R-TEST-9,
//! RULES.md D3520 to D3525). A setting naming an address, a path or a
//! target shown to every user, or kept from the role that acts on it, its
//! started value shown, a member's setting declared for everyone, a
//! plug-in's node setting shown, SERVER's targets shown to a monitor,
//! USERS kept from a monitor or showing no user pinned, and the client
//! authorities taken neither shown nor told.

use super::super::{Mutation, Package};

/// Who sees each setting naming the node's layout.
const SEEN: &str = "settings::a_setting_naming_the_nodes_layout_is_seen_by_whom_acts_on_it";
/// Every text setting seen by everyone chose so.
const CHOSEN: &str = "settings::every_text_setting_seen_by_everyone_was_chosen_so";
/// The client authorities SERVER shows.
const AUTHORITIES: &str = "certificates::the_server_shows_the_client_authorities_it_took";
/// The view of the settings.
const VIEW: &str = "src/system/settings.rs";

/// Each mechanism taken away, which its test must then fail.
pub const LAYOUT_SEEN: [Mutation; 14] = [
    Mutation {
        name: "layout-shown-to-all",
        package: Package::Server,
        breaks: "every user sees a setting that is the owner's alone, as SERVER.HOST (RULES.md D3520)",
        file: VIEW,
        original: "        SeenBy::Owner => seen.is_owner(),\n",
        replacement: "        SeenBy::Owner => true,\n",
        integration: &[SEEN],
        unit: &[],
    },
    Mutation {
        name: "layout-operator-unseen",
        package: Package::Server,
        breaks: "a holder of OPERATOR does not see the TLS files it sets (RULES.md D3520)",
        file: VIEW,
        original: "        SeenBy::Operator => seen.operates(),\n",
        replacement: "        SeenBy::Operator => seen.is_owner(),\n",
        integration: &[SEEN],
        unit: &[],
    },
    Mutation {
        name: "layout-replication-unseen",
        package: Package::Server,
        breaks: "a holder of REPLICATION_ADMIN does not see the members' addresses (RULES.md D3520)",
        file: VIEW,
        original: "        SeenBy::Replication => seen.administers_replication(),\n",
        replacement: "        SeenBy::Replication => seen.is_owner(),\n",
        integration: &[SEEN],
        unit: &[],
    },
    Mutation {
        name: "layout-backup-unseen",
        package: Package::Server,
        breaks: "a holder of BACKUP does not see where backups may go (RULES.md D3520)",
        file: VIEW,
        original: "        SeenBy::Backup => seen.may_back_up(),\n",
        replacement: "        SeenBy::Backup => seen.is_owner(),\n",
        integration: &[SEEN],
        unit: &[],
    },
    Mutation {
        name: "layout-started-shown",
        package: Package::Server,
        breaks: "the value a hidden setting started with is shown to every user (RULES.md D3520)",
        file: VIEW,
        original: "l.started.as_ref().map_or(Value::Null, value),",
        replacement: "l.started.as_ref().map_or(Value::Null, shown),",
        integration: &[SEEN],
        unit: &[],
    },
    Mutation {
        name: "layout-members-for-everyone",
        package: Package::Server,
        breaks: "the members' addresses and the files they are secured by are declared for every user to see (RULES.md D3521)",
        file: "server/src/settings.rs",
        original: "    Definition { seen_by: SeenBy::Replication, ..node(name, kind, default, doc) }\n",
        replacement: "    node(name, kind, default, doc)\n",
        integration: &[SEEN, CHOSEN],
        unit: &[],
    },
    Mutation {
        name: "layout-plugin-node-shown",
        package: Package::Core,
        breaks: "a plug-in's setting of the node's is declared for every user to see (RULES.md D3521)",
        file: "src/plugin/manifest/settings.rs",
        original: "seen_by: if scope == Scope::Node { SeenBy::Owner } else { SeenBy::Everyone },",
        replacement: "seen_by: SeenBy::Everyone,",
        integration: &[],
        unit: &["plugin::manifest::tests::a_plugins_node_setting_is_the_owners_to_see"],
    },
    Mutation {
        name: "layout-targets-to-monitor",
        package: Package::Server,
        breaks: "a holder of MONITOR reads BACKUP_TARGETS in SERVER (RULES.md D3522)",
        file: "server/src/shown/server.rs",
        original: "    if seen.may_back_up() {",
        replacement: "    if seen.may_monitor() {",
        integration: &["shown::a_server_shows_the_targets_of_backups"],
        unit: &[],
    },
    Mutation {
        name: "users-pinned-not-shown",
        package: Package::Core,
        breaks: "USERS shows no user pinned (RULES.md D3523)",
        file: "src/system/users.rs",
        original: "yes(seen.state.pinned(name)),",
        replacement: "yes(false),",
        integration: &["users::pinned::users_shows_whom_the_node_pins"],
        unit: &[],
    },
    Mutation {
        name: "users-monitor-sees-itself",
        package: Package::Core,
        breaks: "a holder of MONITOR sees only itself in USERS (RULES.md D3524)",
        file: "src/system/users.rs",
        original: "        let monitors = seen.may_monitor();\n",
        replacement: "        let monitors = seen.is_owner();\n",
        integration: &["users::a_monitor_sees_every_user"],
        unit: &[],
    },
    Mutation {
        name: "authorities-digest-not-shown",
        package: Package::Server,
        breaks: "SERVER shows no digest of the client authorities taken (RULES.md D3525)",
        file: "server/src/shown/server.rs",
        original: "authorities.as_ref().map_or(Value::Null, |a| Value::Char(a.digest.as_str().into())),",
        replacement: "Value::Null,",
        integration: &[AUTHORITIES],
        unit: &[],
    },
    Mutation {
        name: "authorities-not-kept",
        package: Package::Server,
        breaks: "a TLS keeps nothing of the client authorities it took (RULES.md D3525)",
        file: "server/src/tls.rs",
        original: "    Ok(Offered::of(config, &own, taken))\n",
        replacement: "    Ok(Offered::of(config, &own, taken.and(None)))\n",
        integration: &[AUTHORITIES],
        unit: &[],
    },
    Mutation {
        name: "authorities-not-told",
        package: Package::Server,
        breaks: "tls_reloaded tells no digest of the authorities taken (RULES.md D3525)",
        file: "server/src/tls.rs",
        original: "let ca_digest = offered.authorities.as_ref().map(|a| a.digest.clone()).unwrap_or_default();",
        replacement: "let ca_digest = offered.authorities.as_ref().map(|_| String::new()).unwrap_or_default();",
        integration: &[AUTHORITIES],
        unit: &[],
    },
    Mutation {
        name: "authorities-tls-not-given",
        package: Package::Server,
        breaks: "SERVER is never given its listeners' TLS, so it shows no authorities (RULES.md D3525)",
        file: "server/src/server.rs",
        original: "            drop(home.shown.tls.set(Arc::downgrade(tls)));\n",
        replacement: "            drop(tls);\n",
        integration: &[AUTHORITIES],
        unit: &[],
    },
];
