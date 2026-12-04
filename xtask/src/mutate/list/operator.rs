//! The mutations of OPERATOR, MONITOR and BACKUP as predefined roles
//! (RULES.md R-TEST-9, D3000 to D3009, D3350, D3351). Of OPERATOR, every setting the
//! operator's, a holder let run nothing or every statement of the owner's,
//! its refusal of class 42 alone, a holder managed by USER_ADMIN or made a
//! default role, and its copies unseen. Of MONITOR and BACKUP, a holder of
//! USER_ADMIN refused them, or granting them to a user it does not manage.
//! Of SIGHUP, the storage limit not taken again and a logged setting the
//! file never named put back. Of the read-only switch, a holder refused it,
//! and of the hold, a holder refused it as a setting of the owner's.

use super::{Mutation, Package};

/// The file of the predefined roles' checks.
const CHECKS: &str = "src/db/roles/predefined.rs";
/// The test of what a holder of OPERATOR runs.
const RUNS: &str = "users::operator::a_holder_runs_the_operators_statements_and_no_other";
/// The test of who grants OPERATOR and what USER_ADMIN reaches.
const GRANTS: &str = "users::operator::only_the_owner_grants_operator_and_user_admin_reaches_no_holder";
/// The test of MONITOR and BACKUP granted by a holder of USER_ADMIN.
const DELEGATED: &str = "users::operator::a_holder_of_user_admin_makes_a_monitor_and_a_backup_user";
/// The test of a holder's copies.
const COPIES: &str = "users::operator::a_holder_makes_and_drops_a_copy";
/// The test of the read-only switch a holder turns.
const SWITCHES: &str = "users::operator_read_only::a_holder_turns_the_database_read_only_and_back";
/// The test of the switch a holder turned, kept across a restart.
const KEPT: &str = "users::operator_read_only::the_holders_switch_is_kept_across_a_restart";
/// The test of the hold, the host's.
const HELD: &str = "users::operator_read_only::the_hold_stays_the_hosts";
/// The unit test of SIGHUP and the operator's settings.
const RELOAD: &str = "held::tests::a_reload_takes_the_operators_settings_from_the_file";

/// The mutations of OPERATOR, MONITOR and BACKUP.
pub const OPERATOR: [Mutation; 13] = [
    Mutation {
        name: "operator-every-setting",
        package: Package::Core,
        breaks: "every setting is the operator's, so a holder sets the archive and the formats (RULES.md D3003)",
        file: CHECKS,
        original: "OPERATOR_SETTINGS.iter().any(|s| s.eq_ignore_ascii_case(name.trim()))",
        replacement: "!name.is_empty()",
        integration: &[RUNS],
        unit: &[],
    },
    Mutation {
        name: "operator-runs-nothing",
        package: Package::Core,
        breaks: "a holder of OPERATOR is let run none of the owner's statements (RULES.md D3002)",
        file: CHECKS,
        original: "        if operated && st.operator(&auth) {",
        replacement: "        if operated && st.operator(&auth) && auth.is_empty() {",
        integration: &[RUNS, COPIES],
        unit: &[],
    },
    Mutation {
        name: "operator-runs-everything",
        package: Package::Core,
        breaks: "a holder of OPERATOR runs every statement of the owner's, OWNER TO among them (RULES.md D3002)",
        file: CHECKS,
        original: "        if operated && st.operator(&auth) {",
        replacement: "        if st.operator(&auth) {",
        integration: &[RUNS],
        unit: &[],
    },
    Mutation {
        name: "operator-refused-as-anyone",
        package: Package::Core,
        breaks: "a holder of OPERATOR refused a statement fails with 42000, as one holding nothing (RULES.md D3004)",
        file: CHECKS,
        original: "self.operator(auth).then(|| not_managed(&why()))",
        replacement: "self.operator(auth).then(|| SqlError::new(Code::Privilege, why()))",
        integration: &[RUNS],
        unit: &[],
    },
    Mutation {
        name: "operator-managed-by-user-admin",
        package: Package::Core,
        breaks: "a holder of USER_ADMIN sets a holder of OPERATOR's password and becomes it (RULES.md D3005)",
        file: "src/db/users/admin.rs",
        original: "        } else if self.catalog.roles().holds_predefined(OPERATOR, target) {",
        replacement: "        } else if self.catalog.roles().holds_predefined(OPERATOR, target) && target.is_empty() {",
        integration: &[GRANTS],
        unit: &[],
    },
    Mutation {
        name: "operator-a-default-role",
        package: Package::Core,
        breaks: "a holder of USER_ADMIN makes OPERATOR a user's default role (RULES.md D3005)",
        file: "src/db/users/admin.rs",
        original: "        if predefined(role) && !delegated(role) {",
        replacement: "        if predefined(role) && !delegated(role) && role.is_empty() {",
        integration: &[GRANTS],
        unit: &[],
    },
    Mutation {
        name: "operator-copies-unseen",
        package: Package::Core,
        breaks: "a holder of OPERATOR sees no row of DATABASE_COPIES, the copies it makes (RULES.md D3008)",
        file: "src/system/copies.rs",
        original: "        if !seen.operates() {",
        replacement: "        if !seen.operates() || seen.state.operator(seen.auth) {",
        integration: &[COPIES],
        unit: &[],
    },
    Mutation {
        name: "monitor-not-delegated",
        package: Package::Core,
        breaks: "a holder of USER_ADMIN grants no one MONITOR, so the owner must (RULES.md D3001)",
        file: "src/catalog/roles.rs",
        original: "(MONITOR, true)",
        replacement: "(MONITOR, false)",
        integration: &[DELEGATED],
        unit: &["catalog::roles::tests::the_predefined_roles_and_who_grants_them"],
    },
    Mutation {
        name: "monitor-granted-to-anyone",
        package: Package::Core,
        breaks: "a holder of USER_ADMIN grants MONITOR to the owner, itself or a holder of OPERATOR (RULES.md D3001)",
        file: CHECKS,
        original: "grantees.iter().flatten().find(|user| !st.grants_well_known_to(&a, user))",
        replacement: "grantees.iter().flatten().find(|user| !st.grants_well_known_to(&a, user) && user.is_empty())",
        integration: &[DELEGATED],
        unit: &[],
    },
    Mutation {
        name: "reload-skips-storage-limit",
        package: Package::Turboreld,
        breaks: "SIGHUP leaves STORAGE.MAX_BYTES as it was, so the operator must restart (RULES.md D3007)",
        file: "turboreld/src/held.rs",
        original: "\"DATABASE.HOLD_MESSAGE\", \"STORAGE.MAX_BYTES\",",
        replacement: "\"DATABASE.HOLD_MESSAGE\", \"DATABASE.HOLD\",",
        integration: &[],
        unit: &[RELOAD],
    },
    Mutation {
        name: "reload-drops-logged-setting",
        package: Package::Turboreld,
        breaks: "SIGHUP puts SERVER.TLS_CLIENT_CA back to empty when the file never named it, losing what SQL set (RULES.md D3007)",
        file: "turboreld/src/held.rs",
        original: concat!(
            "!listed.iter().any(|l| l.definition.node && l.source != Source::Default && ",
            "l.definition.name.eq_ignore_ascii_case(name))"
        ),
        replacement: "listed.iter().all(|l| l.definition.name.is_empty())",
        integration: &[],
        unit: &[RELOAD],
    },
    Mutation {
        name: "operator-read-only-owners",
        package: Package::Core,
        breaks: "DATABASE.READ_ONLY is the owner's alone, so a holder cannot hold the group read only or lift it (RULES.md D3350)",
        file: CHECKS,
        original: "    \"DATABASE.READ_ONLY\",",
        replacement: "    \"DATABASE.READ_ONLY.\",",
        integration: &[SWITCHES, KEPT, HELD],
        unit: &[],
    },
    Mutation {
        name: "operator-hold-the-owners",
        package: Package::Core,
        breaks: "a holder of OPERATOR asking for the hold is told 42T01, as though the owner might set it (RULES.md D3351)",
        file: "src/db/session.rs",
        original: "self.as_operator(\"SET DATABASE\", host || crate::db::operator_setting(name))?;",
        replacement: "self.as_operator(\"SET DATABASE\", crate::db::operator_setting(name))?;",
        integration: &[HELD],
        unit: &[],
    },
];
