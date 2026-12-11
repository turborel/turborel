//! The mutations of a database opened again and a session's end (RULES.md
//! R-TEST-9, D1413, D1415, D2940). A following database opens through the
//! records its group knows committed, which a driver records in its
//! journal; a session of a service ended is refused as a connection lost,
//! and so is a change its call makes outside a transaction once the
//! service it was admitted under has ended; a session's end rolls back
//! a transaction an unrecoverable error failed a statement of; and a held
//! database refuses a change as it begins and gives no value it reserved.
//! A catalog file a switch left half made is removed beside the other as
//! the catalog opens, and any other file not a block file refuses it
//! (D3630). A database whose making was stopped is made whole as it opens
//! again, and one made whole whose log is gone is refused (D4318). An
//! opening writes again and syncs the log past its durable position and
//! the catalog's last record, which a failed sync may have left in the
//! system's cache alone (D4320).

use super::super::{Mutation, Package};

/// The unit test of a catalog file half made beside the other.
const HALF_MADE: &str = "db::catalog_file::tests::a_half_made_other_file_is_removed";
/// The unit test of catalog files damaged, still refused.
const DAMAGED: &str = "db::catalog_file::tests::a_damaged_catalog_file_is_still_refused";
/// The unit test of a catalog switch killed at each step.
const KILLED: &str = "db::catalog_file::tests::killed::a_switch_killed_at_each_step_opens_again";

/// The unit test of a catalog file half made alone.
const ALONE: &str = "db::catalog_file::tests::a_half_made_catalog_file_alone_is_removed_where_none_was_ever_whole";
/// The replica's tests of a making stopped at each of its steps.
const STOPPED: [&str; 2] = [
    "unfinished::a_database_whose_making_was_stopped_at_any_step_opens",
    "unfinished::a_member_whose_making_was_stopped_at_any_step_opens",
];
/// The replica's test of a database made whole whose log is gone.
const GONE: &str = "unfinished::a_database_made_whole_whose_log_is_gone_is_refused";
/// The sweep failing each sync of a workload in turn.
const SWEEP: &str = "failed_syncs::every_failed_sync_of_a_workload_loses_no_acknowledged_commit";

/// Each mechanism taken away, which its test must then fail.
pub const REOPENED: [Mutation; 17] = [
    Mutation {
        name: "follow-no-committed-at-open",
        package: Package::Core,
        breaks: "a following database opens from its last checkpoint alone, not through the records its group knows committed",
        file: "src/db/standby/reopen.rs",
        original: "        let through = log.committed();",
        replacement: "        let through = Lsn(0);",
        integration: &["following::a_following_database_opens_through_what_its_group_knows_committed"],
        unit: &[],
    },
    Mutation {
        name: "driver-delivered-not-journaled",
        package: Package::Replication,
        breaks: "a driver keeps no record in its journal of where its database was given the log",
        file: "replication/src/driver/steps.rs",
        original: "            self.journal.delivered(through)?;\n",
        replacement: "",
        integration: &[
            "driver::a_database_opened_again_holds_what_its_driver_delivered",
            "driver::lasting::a_backup_opened_again_after_a_crash_serves_nothing_older",
        ],
        unit: &[],
    },
    Mutation {
        name: "primary-committed-not-journaled",
        package: Package::Replication,
        breaks: "a primary's driver keeps no record in its journal of the records its database wrote that the group committed",
        file: "replication/src/driver/steps.rs",
        original: "            self.journal.delivered(delivered)?;\n",
        replacement: "",
        integration: &["driver::a_primary_opened_again_holds_what_its_group_committed"],
        unit: &[],
    },
    Mutation {
        name: "earlier-session-a-defect",
        package: Package::Core,
        breaks: "a session of a service ended is refused as a defect (SQLCODE -910), not as a connection lost",
        file: "src/db/database/service.rs",
        original: "        Err(SqlError::new(Code::Connection, msg).with_state(SqlState::CONNECTION_FAILURE))",
        replacement: "        Err(SqlError::new(Code::Api, msg))",
        integration: &["following::a_deposed_database_is_opened_again_in_place"],
        unit: &[],
    },
    Mutation {
        name: "change-of-an-ended-service-made",
        package: Package::Core,
        breaks: "a call's change outside a transaction is made on the service current, not refused once its own has ended",
        file: "src/db/database.rs",
        original: "        self.refuse_unadmitted()?;\n",
        replacement: "",
        integration: &[
            "reopen_changes::a_user_created_while_its_database_is_opened_again_is_refused",
            "reopen_changes::a_definition_made_while_its_database_is_opened_again_is_refused",
        ],
        unit: &["db::database::tests::a_change_is_refused_only_for_a_call_of_a_service_ended"],
    },
    Mutation {
        name: "session-end-commits-a-failed-transaction",
        package: Package::Core,
        breaks: "a session's end commits a transaction a conflict failed a statement of, as SESSION.COMMIT_AT_END says",
        file: "src/db/rollback.rs",
        original: "        if self.current_transaction().is_some_and(|tx| tx.failed_unrecoverably()) {",
        replacement: "        if false && self.current_transaction().is_some_and(|tx| tx.failed_unrecoverably()) {",
        integration: &["session_end::a_transaction_a_conflict_failed_is_rolled_back_as_its_session_ends_20_1"],
        unit: &[],
    },
    Mutation {
        name: "held-change-admitted",
        package: Package::Core,
        breaks: "a held database admits a session's change and writes its rows before the log refuses it, so a replay may meet them",
        file: "src/db/admission.rs",
        original: "self.not_read_only().and_then(|()| self.tx.taking_changes()).and_then(|()| self.files.admit_bytes(0))",
        replacement: "self.not_read_only().and_then(|()| self.files.admit_bytes(0))",
        integration: &[
            "held_writes::a_following_database_refuses_a_row_change_before_its_row_is_written",
            "held_writes::every_row_change_of_a_following_database_is_refused_before_its_rows_are_written",
        ],
        unit: &[],
    },
    Mutation {
        name: "held-value-given",
        package: Package::Core,
        breaks: "a deposed database gives a sequence's value it reserved while serving",
        file: "src/db/sequences.rs",
        original: "        if self.log.is_some() {\n            self.tx.taking_changes()?;\n        }\n",
        replacement: "",
        integration: &["held_writes::a_deposed_database_refuses_a_row_change_before_its_row_is_written"],
        unit: &[],
    },
    Mutation {
        name: "catalog-header-long-half-made-refused",
        package: Package::Core,
        breaks: "a catalog file of a header's length a switch left unsynced refuses the catalog, though the other file holds every record",
        file: "src/disk/block/tail.rs",
        original: "    Ok(fs.open(path, OpenMode::ReadOnly)?.size()? <= HEADER_LEN)",
        replacement: "    Ok(fs.open(path, OpenMode::ReadOnly)?.size()? < HEADER_LEN)",
        integration: &[],
        unit: &[HALF_MADE],
    },
    Mutation {
        name: "catalog-unknown-hash-taken-as-half-made",
        package: Package::Core,
        breaks: "a catalog file whose header names a hash function not given is removed as half made, not refused",
        file: "src/disk/block/tail.rs",
        original: "    if error.code != Code::Corrupt {",
        replacement: "    if error.code == Code::Io {",
        integration: &[],
        unit: &[DAMAGED],
    },
    Mutation {
        name: "catalog-half-made-kept",
        package: Package::Core,
        breaks: "a catalog file a switch left half made stays beside the one opened",
        file: "src/db/catalog_file.rs",
        original: "        let mut removed = half.map(|(which, _)| which).into_iter().collect::<Vec<_>>();",
        replacement: "        let mut removed = Vec::new();",
        integration: &["reopen::a_catalog_switch_killed_early_leaves_the_database_whole"],
        unit: &[HALF_MADE, KILLED],
    },
    Mutation {
        name: "unfinished-log-not-made",
        package: Package::Replication,
        breaks: "a database whose making was stopped before its log was made is refused at every start",
        file: "src/db/files/found.rs",
        original: "        let unfinished = image.as_ref().is_none_or(Image::unfinished);",
        replacement: "        let unfinished = false;",
        integration: &STOPPED,
        unit: &[],
    },
    Mutation {
        name: "finished-log-made-again",
        package: Package::Replication,
        breaks: "a database made whole whose log is gone is given an empty one, its records lost unsaid",
        file: "src/db/files/found.rs",
        original: "        let unfinished = image.as_ref().is_none_or(Image::unfinished);",
        replacement: "        let unfinished = true;",
        integration: &[GONE],
        unit: &[],
    },
    Mutation {
        name: "half-made-only-segment-refused",
        package: Package::Replication,
        breaks: "a database whose log's only segment was half made as it was made is refused as it opens",
        file: "src/log/file/open.rs",
        original: "            Err(e) if e.code == Code::Api && !FileLog::exists(&**fs, dir)? => Ok(None),\n",
        replacement: "",
        integration: &STOPPED,
        unit: &[],
    },
    Mutation {
        name: "half-made-catalog-alone-removed",
        package: Package::Core,
        breaks: "a catalog file damaged beside a database's data file is removed, not refused",
        file: "src/db/catalog_file.rs",
        original: "    Ok(!fs.exists(&dir.join(DATA))? || fs.exists(&dir.join(REMADE))?)",
        replacement: "    Ok(!fs.exists(&dir.join(DATA))? || !fs.exists(&dir.join(REMADE))?)",
        integration: &[],
        unit: &[ALONE, DAMAGED],
    },
    Mutation {
        name: "log-tail-not-rewritten",
        package: Package::Core,
        breaks: "a log opened takes as durable the records past its durable position that a failed sync left in the cache alone",
        file: "src/log/file/open.rs",
        original: "        blocks.rewrite_from(from, durability)?;",
        replacement: "        let _ = (from, blocks);",
        integration: &["failed_syncs::a_commit_after_a_failed_log_sync_outlives_a_power_loss", SWEEP],
        unit: &[],
    },
    Mutation {
        name: "catalog-last-not-rewritten",
        package: Package::Core,
        breaks: "a catalog opened relies on its last record though a failed sync left it in the cache alone",
        file: "src/db/catalog_file.rs",
        original: "            active.blocks.rewrite_from(at, Durability::Full)?;",
        replacement: "            let _ = at;",
        integration: &["failed_syncs::a_checkpoint_after_a_failed_catalog_sync_outlives_a_power_loss", SWEEP],
        unit: &[],
    },
];
