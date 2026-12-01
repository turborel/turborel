//! The mutations of a user's limits (RULES.md R-TEST-9, D1485, D1486). Of
//! the parser, a resource named twice taken. Of the log and the
//! checkpoint, limits replayed as none and a checkpoint's left out. Of the
//! STATEMENT LIMIT, one statement more let in, ROLLBACK counted, a
//! statement of EXECUTE or GQL let in uncounted, and one run within a
//! counted statement counted again. Of the
//! WORKER LIMIT, a share taking one place more, and a run that takes no
//! place. Of the server, one login more let in, and a connection counted
//! against itself at ChangeUser.

use super::{Mutation, Package};

/// The file of the limits, their gauges and the admission of a statement.
const LIMITS: &str = "src/db/users/limits.rs";
/// The test of the limits refused.
const REFUSED: &str = "user_limits::limits_are_refused_saying_why";
/// The test of the limits kept across a crash.
const KEPT: &str = "user_limits::limits_survive_a_crash";
/// The test of a statement past its user's STATEMENT LIMIT.
const STATEMENTS: &str = "user_limits::a_statement_past_its_users_statement_limit_is_refused";
/// The test of each way a session starts work refused.
const PATHS: &str = "user_limits_paths::each_way_a_session_starts_work_is_refused_past_the_limit";
/// The test of a statement run within a counted one.
const NESTED: &str = "user_limits_paths::a_statement_run_within_a_counted_one_takes_no_place_more";
/// The unit test of a run within its user's share.
const RUN: &str = "exec::parallel::run::tests::a_run_holds_no_more_workers_than_its_users_share";

/// The mutations of a user's limits.
pub const USER_LIMITS: [Mutation; 11] = [
    Mutation {
        name: "user-limits-resource-twice",
        package: Package::Core,
        breaks: "a <user limit> naming a resource twice is taken, the last one kept",
        file: "src/parser/users.rs",
        original: "if limits.iter().any(|(had, _)| *had == limit.0) {",
        replacement: "if false && limits.iter().any(|(had, _)| *had == limit.0) {",
        integration: &[REFUSED],
        unit: &[],
    },
    Mutation {
        name: "user-limits-replayed-none",
        package: Package::Core,
        breaks: "a user's limits are replayed from the log as none",
        file: "src/db/recovery.rs",
        original: "Change::UserLimits { name, limits } => st.users.replay_limits(name, *limits),",
        replacement: "Change::UserLimits { name, limits: _ } => st.users.replay_limits(name, crate::db::UserLimits::default()),",
        integration: &[KEPT],
        unit: &[],
    },
    Mutation {
        name: "user-limits-checkpoint-unread",
        package: Package::Core,
        breaks: "the limits a checkpoint keeps are not installed as it is read",
        file: "src/db/snapshot.rs",
        original: "snapshot.user_limits.iter().for_each(|(n, l)| self.users.replay_limits(n, *l));",
        replacement: "snapshot.user_limits.iter().for_each(|_| ());",
        integration: &[KEPT],
        unit: &[],
    },
    Mutation {
        name: "user-limits-one-statement-more",
        package: Package::Core,
        breaks: "a user runs one statement more at once than its STATEMENT LIMIT",
        file: LIMITS,
        original: "if crate::threads::below(counted, usize::try_from(most).unwrap_or(usize::MAX)).is_none() {",
        replacement: "if crate::threads::below(counted, usize::try_from(most).unwrap_or(usize::MAX).saturating_add(1)).is_none() {",
        integration: &[STATEMENTS],
        unit: &[],
    },
    Mutation {
        name: "user-limits-rollback-counted",
        package: Package::Core,
        breaks: "ROLLBACK counts under a STATEMENT LIMIT, so a session refused cannot end its transaction",
        file: LIMITS,
        original: "        SqlStatement::Commit\n            | SqlStatement::Rollback\n",
        replacement: "        SqlStatement::Commit\n",
        integration: &[STATEMENTS],
        unit: &[],
    },
    Mutation {
        name: "user-limits-share-one-more",
        package: Package::Core,
        breaks: "a user's share of the workers takes one place more than its WORKER LIMIT",
        file: "src/threads/share.rs",
        original: "below(&self.held.0, self.most).is_some()",
        replacement: "below(&self.held.0, self.most.saturating_add(1)).is_some()",
        integration: &[],
        unit: &["threads::share::tests::a_share_takes_no_more_places_than_its_most", RUN],
    },
    Mutation {
        name: "user-limits-run-takes-no-place",
        package: Package::Core,
        breaks: "a worker runs a morsel of a user's run without taking a place of its share",
        file: "src/exec/parallel/run.rs",
        original: "let placed = self.share.as_ref().is_none_or(Share::take);",
        replacement: "let placed = self.share.as_ref().is_none_or(|_| true);",
        integration: &[],
        unit: &[RUN],
    },
    Mutation {
        name: "user-limits-one-login-more",
        package: Package::Server,
        breaks: "a user holds one connection more than its CONNECTION LIMIT",
        file: "server/src/shown.rs",
        original: "if held >= usize::try_from(most).unwrap_or(usize::MAX) {",
        replacement: "if held > usize::try_from(most).unwrap_or(usize::MAX) {",
        integration: &["user_limits::a_login_past_its_users_connection_limit_is_refused"],
        unit: &[],
    },
    Mutation {
        name: "user-limits-change-user-counts-itself",
        package: Package::Server,
        breaks: "a ChangeUser counts its own connection under the user's CONNECTION LIMIT",
        file: "server/src/shown.rs",
        original: "**id != self.id && e.user.as_deref() == Some(user)",
        replacement: "**id == **id && e.user.as_deref() == Some(user)",
        integration: &["user_limits::a_change_user_past_the_users_connection_limit_is_refused"],
        unit: &[],
    },
    Mutation {
        name: "user-limits-execute-uncounted",
        package: Package::Core,
        breaks: "a statement run directly or prepared, EXECUTE and EXECUTE GQL among them, is let in past the STATEMENT LIMIT",
        file: "src/db/execute.rs",
        original: "let (parsed, _running) = self.admit_statement(&call, parsed);",
        replacement: "let _running = ();",
        integration: &[PATHS, STATEMENTS],
        unit: &[],
    },
    Mutation {
        name: "user-limits-nested-counted",
        package: Package::Core,
        breaks: "a statement run within a counted one takes a place more, so EXECUTE is refused under a limit of 1",
        file: LIMITS,
        original: "if self.limits.held.get() || (!st.users.limited() && !self.limits.shared.get()) {",
        replacement: "if false && self.limits.held.get() || (!st.users.limited() && !self.limits.shared.get()) {",
        integration: &[NESTED],
        unit: &[],
    },
];
