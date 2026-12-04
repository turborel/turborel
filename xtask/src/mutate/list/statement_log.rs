//! The mutations of a user's log of statements (RULES.md R-TEST-9, D2980
//! to D2989). Of a statement's path, the flag left down, every user's
//! statements kept, a refused one dropped, and a backup taking a logged
//! user's read. Of the store, a record replayed under the image's floor,
//! and retention by age or by size skipped. Of the checkpoint, the image's
//! entries left out. Of the system table, every user shown every entry.

use super::{Mutation, Package};

/// The file of a statement's entry as it runs.
const RUN: &str = "src/db/users/statement_log/run.rs";
/// The file of the store of entries.
const KEPT: &str = "src/db/users/statement_log/kept.rs";
/// The test of the entries kept and no others.
const KEPT_ONLY: &str = "users::statement_log::a_users_statements_are_kept_and_no_others";
/// The test of who sees the entries.
const SEEN: &str = "users::statement_log::the_owner_and_a_holder_see_the_entries";
/// The test of retention.
const RETAINED: &str = "users::statement_log::retention_bounds_the_log_by_days_and_bytes";
/// The test of a crash and a checkpoint.
const REOPENED: &str = "users::statement_log::the_log_is_kept_through_a_crash_and_a_checkpoint";

/// The mutations of a user's log of statements.
pub const STATEMENT_LOG: [Mutation; 9] = [
    Mutation {
        name: "statement-log-flag-down",
        package: Package::Core,
        breaks: "the flag a statement asks stays down, so no statement is kept",
        file: "src/db/database/published.rs",
        original: "self.0.statement_logs.store(state.users.any_statement_log(), Ordering::Release);",
        replacement: "self.0.statement_logs.store(false, Ordering::Release);",
        integration: &[KEPT_ONLY],
        unit: &["db::users::statement_log::run::tests::a_statement_with_no_log_on_takes_one_branch"],
    },
    Mutation {
        name: "statement-log-every-user",
        package: Package::Core,
        breaks: "the statements of a user whose log is off are kept",
        file: RUN,
        original: "if !st.users.logs_statements(&self.started) {",
        replacement: "if false && !st.users.logs_statements(&self.started) {",
        integration: &[KEPT_ONLY],
        unit: &["db::users::statement_log::run::tests::a_statement_with_no_log_on_takes_one_branch"],
    },
    Mutation {
        name: "statement-log-refused-dropped",
        package: Package::Core,
        breaks: "a statement refused or failed is not kept",
        file: RUN,
        original: "Err(e) => Some(logged.completed(e.sqlstate(), 0)),",
        replacement: "Err(_) => None,",
        integration: &[KEPT_ONLY, SEEN],
        unit: &[],
    },
    Mutation {
        name: "statement-log-backup-runs",
        package: Package::Replication,
        breaks: "a backup runs a statement of a user whose log is on, which it keeps no entry of",
        file: RUN,
        original: "let taking = st.tx.taking_changes();",
        replacement: "let taking: Result<()> = Ok(());",
        integration: &["statement_log::every_replica_keeps_the_log_through_a_failover"],
        unit: &[],
    },
    Mutation {
        name: "statement-log-floor-ignored",
        package: Package::Core,
        breaks: "a record replayed that the image holds already is taken again",
        file: KEPT,
        original: "if at.0 >= kept.floor {",
        replacement: "if true {",
        integration: &[],
        unit: &["db::users::statement_log::kept::tests::entries_are_held_by_position_and_replayed_once"],
    },
    Mutation {
        name: "statement-log-age-unbounded",
        package: Package::Core,
        breaks: "STATEMENT_LOG.RETAIN_DAYS removes no entry",
        file: KEPT,
        original: "let aged = earliest.is_some_and(|e| oldest.ended < e);",
        replacement: "let aged = earliest.is_some_and(|e| oldest.ended < e && false);",
        integration: &[RETAINED],
        unit: &["db::users::statement_log::kept::tests::retention_removes_the_oldest_by_age_or_by_size"],
    },
    Mutation {
        name: "statement-log-size-unbounded",
        package: Package::Core,
        breaks: "STATEMENT_LOG.RETAIN_BYTES removes no entry",
        file: KEPT,
        original: "let over = keep.bytes != 0 && self.bytes > keep.bytes;",
        replacement: "let over = keep.bytes != 0 && self.bytes > keep.bytes && false;",
        integration: &[RETAINED],
        unit: &["db::users::statement_log::kept::tests::retention_removes_the_oldest_by_age_or_by_size"],
    },
    Mutation {
        name: "statement-log-image-empty",
        package: Package::Core,
        breaks: "a checkpoint's image keeps none of the entries",
        file: "src/db/checkpoint/imaged.rs",
        original: "snapshot.statement_logs.1.retain(|(at, _)| *at < through.0);",
        replacement: "snapshot.statement_logs.1.retain(|(at, _)| *at < through.0 && false);",
        integration: &[REOPENED],
        unit: &[],
    },
    Mutation {
        name: "statement-log-seen-by-all",
        package: Package::Core,
        breaks: "every user sees every entry of INFORMATION_SCHEMA.STATEMENT_LOG",
        file: "src/system/statement_log.rs",
        original: "if !seen.manages(&entry.user) {",
        replacement: "if false && !seen.manages(&entry.user) {",
        integration: &[SEEN],
        unit: &[],
    },
];
