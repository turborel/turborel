//! The mutations of a database made a group in place (RULES.md R-TEST-9,
//! D2930 to D2939). The journal begun alone lets go of the positions the
//! database's files hold; a crash before the member file is written puts
//! the log back; a database whose directory cannot change serves again as
//! it was, its files opened again; one whose log a group keeps is refused;
//! an export leaves the member file out; the node takes the member of the
//! lowest number; a change of members keeps f + 1 of them; a node
//! stopped lets its export go; a node started again, or a command on its
//! stopped directory, takes the member its directory names; an abort of no
//! record refused between epochs stops nothing; and a change whose sync
//! fails is answered as a connection lost, and one naming the members
//! the group has is done.

use super::super::{Mutation, Package};

/// Each mechanism taken away, which its test must then fail.
pub const IN_PLACE: [Mutation; 14] = [
    Mutation {
        name: "begun-alone-keeps-every-position",
        package: Package::Replication,
        breaks: "a journal begun alone lets go of no position, so its records begin at 0, not where the database's log ended",
        file: "replication/src/grouped.rs",
        original: "    journal.retain(Lsn(before))?;\n",
        replacement: "",
        integration: &["grouped::a_journal_begun_alone_serves_where_the_log_ended"],
        unit: &[],
    },
    Mutation {
        name: "joinable-one-short",
        package: Package::Replication,
        breaks: "a change of members keeping f of them, not f + 1, is taken, so its new members wait on one another for good",
        file: "replication/src/grouped.rs",
        original: "    kept > f\n",
        replacement: "    kept >= f\n",
        integration: &["grouped::a_change_its_new_members_could_not_join_is_refused"],
        unit: &[],
    },
    Mutation {
        name: "settled-export-kept",
        package: Package::Server,
        breaks: "a node stopped keeps the export it served, so its database's close waits on the checkpoints for good",
        file: "replication/src/driver/effects.rs",
        original: "            core.source = None;\n        }\n",
        replacement: "        }\n",
        integration: &["grouped::a_member_failing_as_it_joins_holds_nothing_back"],
        unit: &[],
    },
    Mutation {
        name: "settle-no-log-put-back",
        package: Package::Replication,
        breaks: "a crash before the member file was written leaves the log set aside, and the node starts with none",
        file: "replication/src/grouped.rs",
        original: "        fs.rename(&aside, &log)?;\n",
        replacement: "",
        integration: &["grouped::a_crash_part_way_is_settled_as_the_node_starts"],
        unit: &[],
    },
    Mutation {
        name: "regroup-failed-left-closed",
        package: Package::Core,
        breaks: "a database whose directory could not change is left closed, not opened again as it was",
        file: "src/db/standby/grouped.rs",
        original: "        if let Err(failed) = changed {\n            self.begin_again(opening)?;\n            self.service_opened();\n",
        replacement: "        if let Err(failed) = changed {\n",
        integration: &["grouped::a_database_whose_directory_cannot_change_serves_as_it_was"],
        unit: &[],
    },
    Mutation {
        name: "closed-in-place-files-shut",
        package: Package::Core,
        breaks: "a database closed in place refuses every file after, so it is never opened again on its handle",
        file: "src/db/checkpoint.rs",
        original: "        current.files.open_again();\n",
        replacement: "",
        integration: &["grouped::a_database_whose_directory_cannot_change_serves_as_it_was"],
        unit: &[],
    },
    Mutation {
        name: "regroup-kept-not-refused",
        package: Package::Core,
        breaks: "a database whose log a group keeps already is made a group again",
        file: "src/db/standby/grouped.rs",
        original: "        if self.log_storage_set()?.is_some() {\n            return Err(api(\"[EXTENSION] RULES.md D2931: a group keeps the database's log already\"));\n        }\n",
        replacement: "",
        integration: &["grouped::a_database_not_regroupable_is_refused"],
        unit: &[],
    },
    Mutation {
        name: "member-file-exported",
        package: Package::Server,
        breaks: "an export refuses the member file as of no kind it knows, so no member joins a group made in place",
        file: "src/db/export.rs",
        original: "        if within == Path::new(LOCK) || within == Path::new(MEMBER_FILE) {",
        replacement: "        if within == Path::new(LOCK) || MEMBER_FILE.is_empty() {",
        integration: &["grouped::a_single_database_grows_to_three_while_written"],
        unit: &[],
    },
    Mutation {
        name: "grouping-takes-highest",
        package: Package::Server,
        breaks: "the node takes the member of the highest number, so the members added beside it are numbered below it and refused",
        file: "server/src/replication/grouped.rs",
        original: ".min_by_key(|(id, _)| *id)",
        replacement: ".max_by_key(|(id, _)| *id)",
        integration: &["grouped::a_single_database_grows_to_three_while_written"],
        unit: &[],
    },
    Mutation {
        name: "adopt-no-replica",
        package: Package::Turboreld,
        breaks: "a node started again names no replica though its directory names its member, so it does not rejoin its group",
        file: "server/src/replication/grouped.rs",
        original: "    db.set_setting(REPLICA, &Value::Exact(Decimal::new(i128::from(member.id.0), 0)))?;\n",
        replacement: "",
        integration: &["grouped::a_program_grows_to_three_and_its_clients_connect_again"],
        unit: &[],
    },
    Mutation {
        name: "offline-command-no-member",
        package: Package::Turboreld,
        breaks: "alone on a directory made a group in place, its command line naming no replica, is refused as of no replica",
        file: "turboreld/src/member.rs",
        original: "    replication::adopt_named(&db, dir).map_err(|e| format!(\"{}: {e}\", dir.display()))?;\n",
        replacement: "",
        integration: &["grouped::a_program_made_a_group_in_place_is_taken_out_and_grows_back"],
        unit: &[],
    },
    Mutation {
        name: "unrecorded-abort-refused-stops",
        package: Package::Core,
        breaks: "an abort of a transaction with no record, refused between epochs, stops the database's changes, so the primary halts",
        file: "src/txn/logging.rs",
        original: "if e.code == Code::Connection && !self.reached_log() {",
        replacement: "if e.code == Code::Connection && self.reached_log() {",
        integration: &[],
        unit: &["txn::tests::refused::an_abort_refused_between_epochs_stops_changes_only_for_records_left_open"],
    },
    Mutation {
        name: "unknown-outcome-told-failed",
        package: Package::Core,
        breaks: "a change of members whose sync fails is answered as an I/O error though the group may have committed it",
        file: "src/db/users/group.rs",
        original: "st.tx.sync_appended(&*log, lsn).map_err(|e| crate::db::standby::outcome_unknown(&e))?;",
        replacement: "st.tx.sync_appended(&*log, lsn)?;",
        integration: &["grouped::a_change_of_members_whose_sync_fails_is_answered_as_a_connection_lost"],
        unit: &[],
    },
    Mutation {
        name: "same-members-asked-again-refused",
        package: Package::Server,
        breaks: "a change naming the members the group has, asked again after an outcome unknown, is refused",
        file: "src/db/users/group.rs",
        original: "if crate::db::standby::already_members(&*log, parsed) {",
        replacement: "if false {",
        integration: &["grouped::a_single_database_grows_to_three_while_written"],
        unit: &[],
    },
];
