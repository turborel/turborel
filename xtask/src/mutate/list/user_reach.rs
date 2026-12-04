//! The mutations of the users a holder of USER_ADMIN does not reach
//! (RULES.md R-TEST-9, D3060 to D3067). Of reach, a protected user, BACKUP
//! and MONITOR, a role the holder lacks, a role the holder holds, the right
//! to create roles, a schema's owner, a privilege on a table, its grant
//! option, USAGE, and the privileges of the holder's roles, each passed
//! over, and reach left out of the statements and of the rows. Of the
//! protection, a holder protecting a user, the protection not replayed,
//! not taken from the image, kept by a user dropped, not shown, and NOT
//! read the wrong way. Of grants, MONITOR and BACKUP counted for the
//! holder's grants and revokes of them.

use super::{Mutation, Package};

/// The file of reach.
const REACH: &str = "src/db/users/reach.rs";
/// The file of the holders' checks.
const ADMIN: &str = "src/db/users/admin.rs";
/// The test of BACKUP and MONITOR.
const WELL_KNOWN: &str = "users::reach::a_holder_reaches_no_user_that_holds_backup_or_monitor";
/// The test of roles the holder lacks.
const ROLES: &str = "users::reach::a_holder_reaches_no_user_granted_a_role_it_lacks";
/// The test of role creators and schema owners.
const RIGHTS: &str = "users::reach::a_holder_reaches_no_role_creator_nor_schema_owner_beyond_it";
/// The test of privileges the holder lacks.
const PRIVILEGES: &str = "users::reach::a_holder_reaches_no_user_granted_a_privilege_it_lacks";
/// The test of the owner's protection.
const PROTECTS: &str = "users::protected::the_owner_protects_a_user_from_every_holder";
/// The test of who protects.
const ONLY_OWNER: &str = "users::protected::only_the_owner_protects_a_user";
/// The test of the protection kept.
const KEPT: &str = "users::protected::protection_is_kept_through_a_crash_a_checkpoint_and_a_close";
/// The test of the roles a holder gives and takes back.
const TAKES_BACK: &str = "users::reach::a_holder_takes_back_the_monitor_and_backup_it_gave";
/// The test of connections beyond reach.
const CONNECTIONS: &str = "served::a_holder_ends_no_connection_of_a_user_beyond_its_reach";

/// The mutations of reach and protection.
pub const USER_REACH: [Mutation; 19] = [
    Mutation {
        name: "reach-protected-passed-over",
        package: Package::Core,
        breaks: "a holder reaches a user the owner protects",
        file: REACH,
        original: "if self.users.protected(target) {",
        replacement: "if self.users.protected(target) && by.is_empty() {",
        integration: &[PROTECTS, CONNECTIONS],
        unit: &[],
    },
    Mutation {
        name: "reach-well-known-passed-over",
        package: Package::Core,
        breaks: "a holder that holds MONITOR too reaches a user that holds it",
        file: REACH,
        original: "find(|r| granted_well_known(self, target, r))",
        replacement: "find(|r| granted_well_known(self, target, r) && by.is_empty())",
        integration: &[WELL_KNOWN],
        unit: &[],
    },
    Mutation {
        name: "reach-role-passed-over",
        package: Package::Core,
        breaks: "a holder reaches a user granted a role it lacks",
        file: REACH,
        original: "find(|r| !mine.contains(r))",
        replacement: "find(|r| !mine.contains(r) && by.is_empty())",
        integration: &[ROLES, CONNECTIONS],
        unit: &[],
    },
    Mutation {
        name: "reach-role-held-refused",
        package: Package::Core,
        breaks: "a holder reaches no user granted any role, one it holds too",
        file: REACH,
        original: "find(|r| !mine.contains(r))",
        replacement: "find(|r| !r.is_empty())",
        integration: &[ROLES, "users::user_admin::a_holder_manages_a_user_without_the_owner"],
        unit: &[],
    },
    Mutation {
        name: "reach-creator-passed-over",
        package: Package::Core,
        breaks: "a holder not allowed to create roles reaches a user allowed",
        file: REACH,
        original: "if self.users.creates_roles(target) && !self.users.creates_roles(by) {",
        replacement: "if self.users.creates_roles(target) && by.is_empty() {",
        integration: &[RIGHTS],
        unit: &[],
    },
    Mutation {
        name: "reach-schema-owner-passed-over",
        package: Package::Core,
        breaks: "a holder reaches, and drops, a schema's owner",
        file: REACH,
        original: "find(|s| cat.schema_owner(s) == Some(target))",
        replacement: "find(|s| cat.schema_owner(s) == Some(by))",
        integration: &[RIGHTS, "users::user_admin::a_holder_makes_no_user_of_a_name_the_database_knows"],
        unit: &[],
    },
    Mutation {
        name: "reach-table-privilege-passed-over",
        package: Package::Core,
        breaks: "a holder reaches a user granted a privilege on a table it lacks",
        file: REACH,
        original: "if held.is_empty() {",
        replacement: "if !held.is_empty() {",
        integration: &[PRIVILEGES],
        unit: &[],
    },
    Mutation {
        name: "reach-grant-option-passed-over",
        package: Package::Core,
        breaks: "a holder that holds a privilege without the grant option reaches a user that holds it with",
        file: REACH,
        original: "if let Some(missing) = mine_grantable.missing(&grantable, &names) {",
        replacement: "if let Some(missing) = mine_grantable.missing(&Actions::default(), &names) {",
        integration: &[PRIVILEGES],
        unit: &[],
    },
    Mutation {
        name: "reach-usage-passed-over",
        package: Package::Core,
        breaks: "a holder reaches a user granted USAGE it lacks",
        file: REACH,
        original: "if theirs.is_empty() {",
        replacement: "if !theirs.is_empty() {",
        integration: &[PRIVILEGES],
        unit: &[],
    },
    Mutation {
        name: "reach-holder-roles-privileges-lost",
        package: Package::Core,
        breaks: "a holder holds no privilege through a role it holds",
        file: REACH,
        original: "cells.extend(mine.iter().map(|role| Who { auth: by, role: Some(*role), roles }));",
        replacement: "cells.extend(mine.iter().take(0).map(|role| Who { auth: by, role: Some(*role), roles }));",
        integration: &[PRIVILEGES],
        unit: &[],
    },
    Mutation {
        name: "reach-well-known-counted-for-grants",
        package: Package::Core,
        breaks: "a holder revokes no MONITOR or BACKUP it gave",
        file: REACH,
        original: "(holder && self.beyond(by, target, false).is_none())",
        replacement: "(holder && self.beyond(by, target, true).is_none())",
        integration: &[TAKES_BACK, "users::operator::a_holder_of_user_admin_makes_a_monitor_and_a_backup_user"],
        unit: &[],
    },
    Mutation {
        name: "reach-rows-shown",
        package: Package::Core,
        breaks: "a holder sees the rows of users beyond its reach",
        file: ADMIN,
        original: "(holder && self.beyond_reach(by, target).is_none())",
        replacement: "holder",
        integration: &[WELL_KNOWN, PROTECTS],
        unit: &[],
    },
    Mutation {
        name: "reach-statements-taken",
        package: Package::Core,
        breaks: "a holder alters, drops and ends the connections of users beyond its reach",
        file: ADMIN,
        original: "if let Some(why) = self.beyond_reach(by, target) {",
        replacement: "if let Some(why) = self.beyond_reach(by, target).filter(|_| by.is_empty()) {",
        integration: &[WELL_KNOWN, PROTECTS, CONNECTIONS],
        unit: &[],
    },
    Mutation {
        name: "protect-by-a-holder",
        package: Package::Core,
        breaks: "a holder protects a user it manages",
        file: "src/db/users/protected.rs",
        original: "if self.users.owner() == Some(by) {",
        replacement: "if self.users.owner() == Some(by) || self.user_admin(by) {",
        integration: &[ONLY_OWNER],
        unit: &[],
    },
    Mutation {
        name: "protected-not-replayed",
        package: Package::Core,
        breaks: "recovery and a replica pass a user's protection over",
        file: "src/db/recovery.rs",
        original: "Change::UserProtected { name, protected } => st.users.replay_protected(name, *protected),",
        replacement: "Change::UserProtected { .. } => {}",
        integration: &[KEPT, "replicated_state::every_kind_of_record_is_written_and_replayed"],
        unit: &[],
    },
    Mutation {
        name: "protected-not-from-the-image",
        package: Package::Core,
        breaks: "a database opened from a checkpoint's image protects no user",
        file: "src/db/snapshot.rs",
        original: "snapshot.protected.iter().for_each(|n| self.users.replay_protected(n, true));",
        replacement: "",
        integration: &[KEPT],
        unit: &[],
    },
    Mutation {
        name: "protected-kept-when-dropped",
        package: Package::Core,
        breaks: "a user made again of a dropped user's name is protected as the dropped one was",
        file: "src/db/users.rs",
        original: "self.replay_protected(name, false);",
        replacement: "",
        integration: &[ONLY_OWNER],
        unit: &[],
    },
    Mutation {
        name: "protected-not-shown",
        package: Package::Core,
        breaks: "USERS shows no user protected",
        file: "src/system/users.rs",
        original: "yes(users.protected(name)),",
        replacement: "yes(false),",
        integration: &[PROTECTS],
        unit: &[],
    },
    Mutation {
        name: "protected-not-read-backwards",
        package: Package::Core,
        breaks: "PROTECTED protects no more and NOT PROTECTED protects",
        file: "src/parser/users.rs",
        original: "let protected = !self.accept_kw(kw::NOT);",
        replacement: "let protected = self.accept_kw(kw::NOT);",
        integration: &[PROTECTS, ONLY_OWNER, KEPT],
        unit: &[],
    },
];
