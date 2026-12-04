//! The mutations of REPLICATION_ADMIN (RULES.md R-TEST-9, D2950 to D2956).
//! Of the role, its name no predefined role's. Of the holders, every user
//! a holder, the owner no more let run the statements, and the holders
//! refused them as before. Of what is told and shown, a change of the
//! members and a hand over told as the API's, and a holder shown REPLICAS
//! as a monitor is.

use super::{Mutation, Package};

/// The file of the holders' checks.
const CHECKS: &str = "src/db/users/replication_admin.rs";
/// The core's test of the grants of REPLICATION_ADMIN.
const GRANTS: &str = "users::replication_admin::only_the_owner_grants_and_revokes_replication_admin";
/// The core's test of who runs ALTER DATABASE REPLICATION.
const RUNS: &str = "users::replication_admin::a_holder_runs_alter_database_replication";
/// The core's test of a revoke mid-session.
const REVOKED: &str = "users::replication_admin::a_holder_revoked_mid_session_is_refused_from_its_next_statement";
/// The server's test of a holder in a replica group.
const GROUP: &str = "replication_admin::a_holder_adds_replaces_and_removes_members";

/// The mutations of REPLICATION_ADMIN.
pub const REPLICATION_ADMIN: [Mutation; 7] = [
    Mutation {
        name: "replication-admin-no-role",
        package: Package::Core,
        breaks: "REPLICATION_ADMIN is no predefined role, so the owner grants it to no one",
        file: "src/catalog/roles.rs",
        original: "[USER_ADMIN, REPLICATION_ADMIN].contains(&name)",
        replacement: "[USER_ADMIN].contains(&name)",
        integration: &[GRANTS, RUNS, REVOKED],
        unit: &["catalog::roles::tests::replication_admin_is_a_role_held_only_by_its_own_grant"],
    },
    Mutation {
        name: "replication-admin-every-user",
        package: Package::Core,
        breaks: "every user holds REPLICATION_ADMIN",
        file: CHECKS,
        original: "self.users.exists(name) && self.catalog.roles().holds_predefined(REPLICATION_ADMIN, name)",
        replacement: "self.users.exists(name)",
        integration: &[GRANTS, RUNS, REVOKED],
        unit: &[],
    },
    Mutation {
        name: "replication-admin-not-the-owner",
        package: Package::Core,
        breaks: "the owner runs ALTER DATABASE REPLICATION only if it holds the role",
        file: CHECKS,
        original: "self.users.owner() == Some(name) || self.replication_admin(name)",
        replacement: "self.replication_admin(name)",
        integration: &[RUNS],
        unit: &[],
    },
    Mutation {
        name: "replication-admin-owner-alone",
        package: Package::Core,
        breaks: "a holder is refused ALTER DATABASE REPLICATION, which the owner alone runs",
        file: "src/db/users/statement.rs",
        original: "self.as_replication_admin(\"ALTER DATABASE REPLICATION\")?;",
        replacement: "self.as_owner(\"ALTER DATABASE REPLICATION\")?;",
        integration: &[RUNS, REVOKED],
        unit: &[],
    },
    Mutation {
        name: "replication-admin-reconfigured-untold",
        package: Package::Server,
        breaks: "a change of the members is told as the API's, with no one who asked",
        file: "src/db/users.rs",
        original: "self.db.reconfigure_as(members, Some(&me))",
        replacement: "self.db.reconfigure_as(members, None)",
        integration: &[GROUP],
        unit: &[],
    },
    Mutation {
        name: "replication-admin-handed-over-untold",
        package: Package::Server,
        breaks: "a hand over of the primacy is told as the API's, with no one who asked",
        file: "src/db/users.rs",
        original: "self.db.hand_over_as(member, Some(&me))",
        replacement: "self.db.hand_over_as(member, None)",
        integration: &[GROUP],
        unit: &[],
    },
    Mutation {
        name: "replication-admin-replicas-unseen",
        package: Package::Server,
        breaks: "a holder sees REPLICAS only as a monitor does, so none of it",
        file: "server/src/replication/shown.rs",
        original: "let owner = seen.administers_replication();",
        replacement: "let owner = seen.is_owner();",
        integration: &[GROUP],
        unit: &[],
    },
];
