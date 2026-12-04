//! The mutations of a database opened again and a session's end (RULES.md
//! R-TEST-9, D1413, D1415, D2940). A following database opens through the
//! records its group knows committed, which a driver records in its
//! journal; a session of a service ended is refused as a connection lost,
//! and so is a change its call makes outside a transaction once the
//! service it was admitted under has ended; a session's end rolls back
//! a transaction an unrecoverable error failed a statement of; and a held
//! database refuses a change as it begins and gives no value it reserved.

use super::super::{Mutation, Package};

/// Each mechanism taken away, which its test must then fail.
pub const REOPENED: [Mutation; 8] = [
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
        file: "replication/src/driver/effects.rs",
        original: "        core.journal.delivered(last)?;\n",
        replacement: "",
        integration: &["driver::a_database_opened_again_holds_what_its_driver_delivered"],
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
];
