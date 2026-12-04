//! The mutations of USER_ADMIN (RULES.md R-TEST-9, D2740 to D2749). Of the
//! role, its name no role's, a grant by any grantor, the admin option
//! taken, and a revoke of the grantor's own alone. Of the holders, every
//! user a holder, a holder managing the owner, another holder or itself,
//! and a name known made a user. Of what a holder gives, the right to
//! create roles it lacks and a default role not held. Of connections and
//! rows, a connection of any user ended, a holder seeing only itself in
//! USERS, and in CONNECTIONS, and a refusal of class 42 alone.

use super::{Mutation, Package};

/// The file of the holders' checks.
const ADMIN: &str = "src/db/users/admin.rs";
/// The core's tests of USER_ADMIN.
const MANAGES: &str = "users::user_admin::a_holder_manages_a_user_without_the_owner";
/// The test of the refusals of the owner, the holders and the holder.
const REFUSED: &str = "users::user_admin::a_holder_is_refused_the_owner_the_holders_and_itself";
/// The test of the grants of USER_ADMIN.
const GRANTS: &str = "users::user_admin::only_the_owner_grants_and_revokes_user_admin";
/// The test of what a holder gives.
const GIVES: &str = "users::user_admin::a_holder_gives_no_more_than_it_has";
/// The test of a revoke mid-session.
const REVOKED: &str = "users::user_admin::a_holder_revoked_mid_session_is_refused_from_its_next_statement";
/// The test of names known.
const KNOWN: &str = "users::user_admin::a_holder_makes_no_user_of_a_name_the_database_knows";

/// The mutations of USER_ADMIN.
pub const USER_ADMIN: [Mutation; 15] = [
    Mutation {
        name: "user-admin-no-role",
        package: Package::Core,
        breaks: "USER_ADMIN is no role, so the owner grants it to no one",
        file: "src/catalog/roles.rs",
        original: "predefined(name) || self.names.iter().any(|n| n == name)",
        replacement: "self.names.iter().any(|n| n == name)",
        integration: &[GRANTS, MANAGES],
        unit: &["catalog::roles::tests::user_admin_is_a_role_held_only_by_its_own_grant"],
    },
    Mutation {
        name: "user-admin-granted-by-anyone",
        package: Package::Core,
        breaks: "a holder grants USER_ADMIN, as any user may",
        file: "src/db/roles/predefined.rs",
        original: "if st.users.owner() == Some(a.as_str()) {",
        replacement: "if st.users.owner().is_some() {",
        integration: &[GRANTS],
        unit: &[],
    },
    Mutation {
        name: "user-admin-admin-option",
        package: Package::Core,
        breaks: "USER_ADMIN is granted WITH ADMIN OPTION",
        file: "src/db/roles.rs",
        original: "predefined::predefined_granted(role, &roles, grantees, admin).or_at(*at)?;",
        replacement: "predefined::predefined_granted(role, &roles, grantees, false).or_at(*at)?;",
        integration: &[GRANTS],
        unit: &[],
    },
    Mutation {
        name: "user-admin-revoked-by-grantor",
        package: Package::Core,
        breaks: "a revoke of USER_ADMIN takes only its grantor's grants, so a new owner revokes none",
        file: "src/db/roles/revoke.rs",
        original: "(x.grantor == a || predefined(&x.role))",
        replacement: "(x.grantor == a)",
        integration: &[GRANTS],
        unit: &[],
    },
    Mutation {
        name: "user-admin-every-user",
        package: Package::Core,
        breaks: "every user holds USER_ADMIN",
        file: ADMIN,
        original: "self.users.exists(name) && self.catalog.roles().holds_user_admin(name)",
        replacement: "self.users.exists(name)",
        integration: &[REFUSED, REVOKED],
        unit: &[],
    },
    Mutation {
        name: "user-admin-manages-owner",
        package: Package::Core,
        breaks: "a holder manages the owner",
        file: ADMIN,
        original: "if self.users.owner() == Some(target) {",
        replacement: "if self.users.owner() == Some(\"\") {",
        integration: &[REFUSED],
        unit: &[],
    },
    Mutation {
        name: "user-admin-manages-itself",
        package: Package::Core,
        breaks: "a holder manages itself",
        file: ADMIN,
        original: "} else if by == target {",
        replacement: "} else if by.is_empty() {",
        integration: &[REFUSED],
        unit: &[],
    },
    Mutation {
        name: "user-admin-manages-holders",
        package: Package::Core,
        breaks: "a holder manages another holder",
        file: ADMIN,
        original: "} else if self.catalog.roles().holds_user_admin(target) {",
        replacement: "} else if self.catalog.roles().holds_user_admin(\"\") {",
        integration: &[REFUSED],
        unit: &[],
    },
    Mutation {
        name: "user-admin-known-name",
        package: Package::Core,
        breaks: "a holder makes a user of a name the database knows",
        file: ADMIN,
        original: "if act == Act::Create && fresh && self.known_identifier(target) {",
        replacement: "if act == Act::Drop && fresh && self.known_identifier(target) {",
        integration: &[KNOWN],
        unit: &[],
    },
    Mutation {
        name: "user-admin-gives-creator",
        package: Package::Core,
        breaks: "a holder gives the right to create roles it lacks",
        file: ADMIN,
        original: "if given.creator == Some(true) && !self.users.creates_roles(by) {",
        replacement: "if given.creator == Some(false) && !self.users.creates_roles(by) {",
        integration: &[GIVES],
        unit: &[],
    },
    Mutation {
        name: "user-admin-default-not-held",
        package: Package::Core,
        breaks: "a holder makes a default role of a role the user does not hold",
        file: ADMIN,
        original: "if !granted_to(self.catalog.roles(), target, role) {",
        replacement: "if !self.catalog.roles().is_role(role) {",
        integration: &[GIVES],
        unit: &[],
    },
    Mutation {
        name: "user-admin-ends-any",
        package: Package::Core,
        breaks: "a holder ends the connection of any user",
        file: "src/db/served.rs",
        original: "ConnectionUser::User(user) => st.may_manage(Asker::Session(&me), &user, Act::Change).map(|()| true),",
        replacement: "ConnectionUser::User(_) => Ok(true),",
        integration: &["served::a_holder_ends_the_connections_of_the_users_it_manages"],
        unit: &[],
    },
    Mutation {
        name: "user-admin-users-unseen",
        package: Package::Core,
        breaks: "a holder sees itself alone in USERS",
        file: "src/system/users.rs",
        original: "name.as_str() == seen.auth || seen.manages(name)",
        replacement: "name.as_str() == seen.auth || seen.state.users.owner() == Some(seen.auth)",
        integration: &[MANAGES],
        unit: &[],
    },
    Mutation {
        name: "user-admin-state-42000",
        package: Package::Core,
        breaks: "a user a holder does not manage is refused with the class's own SQLSTATE",
        file: "src/error/users.rs",
        original: "SqlState::of_bytes(*b\"42T01\")",
        replacement: "SqlState::of_bytes(*b\"42000\")",
        integration: &[REFUSED],
        unit: &[],
    },
    Mutation {
        name: "user-admin-connections-unseen",
        package: Package::Server,
        breaks: "a holder sees its own connections alone in CONNECTIONS",
        file: "server/src/shown.rs",
        original: "every || e.user.as_deref().is_some_and(|u| u == seen.auth || seen.manages(u))",
        replacement: "every || e.user.as_deref().is_some_and(|u| u == seen.auth)",
        integration: &["user_admin::a_holder_manages_a_certificate_user_over_the_wire"],
        unit: &[],
    },
];
