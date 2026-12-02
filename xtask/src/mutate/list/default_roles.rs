//! The mutations of a user's default role and the role a connection names
//! (RULES.md R-TEST-9, D2600 to D2606). Of the parser, a `<default role>`
//! written twice taken. Of the catalog, a role that is no role kept, a
//! user dropped keeping its role, and USERS showing none. Of the log and
//! the checkpoint, a role replayed as none and a checkpoint's left out. Of
//! a session's start, a role not granted set, a role granted not set, and
//! one passed over in silence. Of the server, the notice of one passed
//! over not sent or sent without its severity, a Hello's role not set, Reset not setting it again, and
//! ChangeUser's role not set or not kept. Of the program, `--role` not
//! sent.

use super::{Mutation, Package};

/// The file of the default role.
const ROLES: &str = "src/db/users/default_role.rs";
/// The file of the server's ChangeUser and Reset.
const RENEW: &str = "server/src/native/renew.rs";
/// The test of the statements of users.
const WRITTEN: &str = "users::default_roles::create_and_alter_user_write_a_default_role";
/// The test of a session beginning with the role.
const BEGUN: &str = "users::default_roles::a_session_begins_with_its_users_default_role";
/// The test of a role revoked or dropped.
const PASSED: &str = "users::default_roles::a_default_role_revoked_or_dropped_is_passed_over_and_told";
/// The test of the role kept across a crash and a checkpoint.
const KEPT: &str = "users::default_roles::a_default_role_is_kept_through_a_crash_and_a_checkpoint";
/// The server's test of the role named at sign-in.
const NAMED: &str = "default_roles::a_role_named_at_sign_in_is_set_or_refused";
/// The server's test of ChangeUser.
const CHANGED: &str = "default_roles::change_user_begins_the_new_users_role";

/// The mutations of a user's default role.
pub const DEFAULT_ROLES: [Mutation; 15] = [
    Mutation {
        name: "default-role-written-twice",
        package: Package::Core,
        breaks: "a <default role> written twice is taken, the last kept",
        file: "src/parser/users.rs",
        original: "if role.is_some() {",
        replacement: "if false && role.is_some() {",
        integration: &[WRITTEN],
        unit: &[],
    },
    Mutation {
        name: "default-role-no-role",
        package: Package::Core,
        breaks: "a name that is no role's is kept as a user's default role",
        file: ROLES,
        original: "if self.catalog.roles().is_role(role) {",
        replacement: "if true || self.catalog.roles().is_role(role) {",
        integration: &[WRITTEN],
        unit: &[],
    },
    Mutation {
        name: "default-role-kept-by-dropped-user",
        package: Package::Core,
        breaks: "a user dropped keeps its default role, and a user made again of its name has it",
        file: "src/db/users.rs",
        original: "            self.replay_default_role(name, None);",
        replacement: "",
        integration: &[WRITTEN],
        unit: &[],
    },
    Mutation {
        name: "default-role-not-shown",
        package: Package::Core,
        breaks: "USERS shows no user's default role",
        file: "src/system/users.rs",
        original: "users.default_role(name).map_or(Value::Null, text),",
        replacement: "Value::Null,",
        integration: &[WRITTEN],
        unit: &[],
    },
    Mutation {
        name: "default-role-replayed-none",
        package: Package::Core,
        breaks: "a default role is replayed from the log as none",
        file: "src/db/recovery.rs",
        original: "Change::UserRole { name, role } => st.users.replay_default_role(name, role.as_deref()),",
        replacement: "Change::UserRole { name, role: _ } => st.users.replay_default_role(name, None),",
        integration: &[KEPT],
        unit: &[],
    },
    Mutation {
        name: "default-role-checkpoint-unread",
        package: Package::Core,
        breaks: "the default roles a checkpoint keeps are not installed as it is read",
        file: "src/db/snapshot.rs",
        original: "snapshot.default_roles.iter().for_each(|(n, r)| self.users.replay_default_role(n, Some(r)));",
        replacement: "snapshot.default_roles.iter().for_each(|_| ());",
        integration: &[KEPT],
        unit: &[],
    },
    Mutation {
        name: "default-role-set-ungranted",
        package: Package::Core,
        breaks: "a session begins with its user's default role though it is granted no more",
        file: ROLES,
        original: "if !crate::db::roles::granted_to(st.catalog.roles(), &user, role) {",
        replacement: "if false && !crate::db::roles::granted_to(st.catalog.roles(), &user, role) {",
        integration: &[PASSED],
        unit: &[],
    },
    Mutation {
        name: "default-role-not-set",
        package: Package::Core,
        breaks: "a session begins with no role though its user's default is granted",
        file: ROLES,
        original: "self.role.replace(Some(role.to_owned()));",
        replacement: "drop(role);",
        integration: &[BEGUN],
        unit: &[],
    },
    Mutation {
        name: "default-role-passed-silently",
        package: Package::Core,
        breaks: "a default role passed over is not told to the diagnostics",
        file: ROLES,
        original: "self.db.emit(&Event::RolePassedOver { user, role: role.to_owned() });",
        replacement: "drop((user, Event::Closed));",
        integration: &[PASSED],
        unit: &[],
    },
    Mutation {
        name: "default-role-notice-unsent",
        package: Package::Server,
        breaks: "a client granted notices is not told its default role was passed over",
        file: "server/src/native/notices.rs",
        original: "if !granted.has(NOTICES) {",
        replacement: "if true || !granted.has(NOTICES) {",
        integration: &["default_roles::a_default_role_passed_over_is_told_at_sign_in"],
        unit: &[],
    },
    Mutation {
        name: "login-notice-plain",
        package: Package::Server,
        breaks: "a Notice before Ready is sent without its diagnostics though they were granted",
        file: "server/src/native.rs",
        original: "    wire.grant(None, granted.has(DIAGNOSTICS));",
        replacement: "",
        integration: &["default_roles::a_default_role_passed_over_is_told_at_sign_in"],
        unit: &[],
    },
    Mutation {
        name: "hello-role-unset",
        package: Package::Server,
        breaks: "the role a Hello names is not set, and one not held is not refused",
        file: "server/src/native.rs",
        original: "role.map_or(Ok(()), |role| session.set_role_named(role))",
        replacement: "role.map_or(Ok(()), |_| Ok(()))",
        integration: &[NAMED],
        unit: &[],
    },
    Mutation {
        name: "reset-role-unset",
        package: Package::Server,
        breaks: "Reset does not set again the role the connection named",
        file: RENEW,
        original: "super::named_role(&session, login.role.as_deref())?;",
        replacement: "super::named_role(&session, None)?;",
        integration: &[NAMED, CHANGED],
        unit: &[],
    },
    Mutation {
        name: "change-user-role-unset",
        package: Package::Server,
        breaks: "the role a ChangeUser names is not set, and one not held is not refused",
        file: RENEW,
        original: "super::named_role(&session, role.as_deref())?;",
        replacement: "super::named_role(&session, None)?;",
        integration: &[CHANGED],
        unit: &[],
    },
    Mutation {
        name: "cli-role-not-sent",
        package: Package::Cli,
        breaks: "the program's --role is read and not sent",
        file: "cli/src/args.rs",
        original: "\"--role\" => named.role = Some(value()?),",
        replacement: "\"--role\" => drop(value()?),",
        integration: &["connections::the_role_option_sets_the_role_at_sign_in"],
        unit: &[],
    },
];
