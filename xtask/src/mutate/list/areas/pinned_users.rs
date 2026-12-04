//! The mutations of the users the node pins, USERS.PINNED (R-TEST-9,
//! RULES.md D3380 to D3385). The check not run, each statement it refuses
//! let through, the refusals' states alike, a name no user has pinned, a
//! malformed list taken, SQL setting the list and SIGHUP leaving it as it
//! was.

use super::super::{Mutation, Package};

/// The refusals of a pinned user's statements.
const REFUSED: &str = "users::pinned::a_pinned_users_sign_in_and_protection_are_refused_to_the_owner";
/// A user pinned before it is made.
const MADE_LATER: &str = "users::pinned::a_user_pinned_before_it_is_made_is_pinned_once_made";
/// A change of the list, and SQL refused it.
const CHANGED: &str = "users::pinned::a_change_of_the_pinned_users_holds_at_once_and_sql_never_sets_it";
/// What a statement would change of a pinned user.
const PINNED: &str = "src/db/users/pinned.rs";

/// Each mechanism taken away, which its test must then fail.
pub const PINNED_USERS: [Mutation; 9] = [
    Mutation {
        name: "pinned-unchecked",
        package: Package::Core,
        breaks: "a user statement runs with no check of USERS.PINNED, so the owner drops a pinned user (RULES.md D3382)",
        file: "src/db/users/statement.rs",
        original: "        seen.may_change_pinned(stmt)?;\n",
        replacement: "",
        integration: &[REFUSED, MADE_LATER, CHANGED],
        unit: &[],
    },
    Mutation {
        name: "pinned-sign-in-changed",
        package: Package::Core,
        breaks: "a pinned user's password, sign-in and certificate cutoff change (RULES.md D3382)",
        file: PINNED,
        original: "            Some((name, Pinned::SignIn))",
        replacement: "            name.0.is_empty().then_some((name, Pinned::SignIn))",
        integration: &[REFUSED],
        unit: &[],
    },
    Mutation {
        name: "pinned-protection-taken",
        package: Package::Core,
        breaks: "NOT PROTECTED of a pinned user goes on and PROTECTED is refused (RULES.md D3382)",
        file: PINNED,
        original: "(!protected).then_some((name, Pinned::Protection))",
        replacement: "(*protected).then_some((name, Pinned::Protection))",
        integration: &[REFUSED],
        unit: &[],
    },
    Mutation {
        name: "pinned-dropped",
        package: Package::Core,
        breaks: "DROP USER of a pinned user goes on (RULES.md D3382)",
        file: PINNED,
        original: "UserStatement::Drop { name } => Some((name, Pinned::Dropped)),",
        replacement: "UserStatement::Drop { name } => name.0.is_empty().then_some((name, Pinned::Dropped)),",
        integration: &[REFUSED, MADE_LATER, CHANGED],
        unit: &[],
    },
    Mutation {
        name: "pinned-states-alike",
        package: Package::Core,
        breaks: "NOT PROTECTED of a pinned user is refused with the sign-in's SQLSTATE (RULES.md D3383)",
        file: PINNED,
        original: "Pinned::Protection => (SqlState::PINNED_PROTECTION,",
        replacement: "Pinned::Protection => (SqlState::PINNED_SIGN_IN,",
        integration: &[REFUSED],
        unit: &[],
    },
    Mutation {
        name: "pinned-no-such-user",
        package: Package::Core,
        breaks: "a name no user has counts as pinned, so DROP USER of it is refused as pinned (RULES.md D3384)",
        file: PINNED,
        original: "self.users.exists(name) && pinned_users(",
        replacement: "pinned_users(",
        integration: &[MADE_LATER],
        unit: &[],
    },
    Mutation {
        name: "pinned-malformed-taken",
        package: Package::Core,
        breaks: "a malformed USERS.PINNED is taken, so it pins no one (RULES.md D3381)",
        file: "src/db/settings/live.rs",
        original: "            && pinned_users(list).is_none()\n",
        replacement: "            && pinned_users(list).is_some_and(|_| false)\n",
        integration: &[CHANGED],
        unit: &[],
    },
    Mutation {
        name: "pinned-set-by-sql",
        package: Package::Core,
        breaks: "SQL sets USERS.PINNED, so the owner unpins a user (RULES.md D3381)",
        file: "src/settings/plugins.rs",
        original: "    \"USERS.PINNED\",\n",
        replacement: "    \"USERS.PINNED.NONE\",\n",
        integration: &[CHANGED],
        unit: &[],
    },
    Mutation {
        name: "pinned-not-retaken",
        package: Package::Turboreld,
        breaks: "SIGHUP leaves USERS.PINNED as it was, the file changed (RULES.md D3381)",
        file: "turboreld/src/held.rs",
        original: "\"BACKUP.TARGETS\", \"USERS.PINNED\"];",
        replacement: "\"BACKUP.TARGETS\", \"USERS.PINNED.NONE\"];",
        integration: &["pinned::sighup_takes_the_pinned_users_again_from_the_file"],
        unit: &[],
    },
];
