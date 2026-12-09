//! The mutations of a replica's journal made durable apart from its ticks
//! (RULES.md R-TEST-9, D1635 to D1637). The sync waits with no lock held,
//! on a job of its own. A record truncated while its sync flies waits for
//! the next, and a retention's cut waits for a sync. A retention never
//! cuts the journal's last state or the mark of its first record kept
//! (D3500). A backup's database is given records only through where its
//! journal's delivered entries are durable, and a deposed primary's
//! journal is made durable before its database is opened again (D4140 to
//! D4143). A replica made again serves nothing until it rejoins its group
//! and holds what the group committed, and a plug-in's journal keeps its
//! delivered position as the file journal does (D4144 to D4146).

use super::super::{Mutation, Package};

/// The test of a primary beating while its journal syncs.
const BEATS: &str = "durable::a_primary_beats_and_appends_while_its_journal_syncs";
/// The test of the sync's own job.
const OWN_JOB: &str = "durable::a_drivers_journal_is_made_durable_on_its_own_job";
/// The test of a record truncated while its sync flies.
const FLIES: &str = "durable::a_record_truncated_while_its_sync_flies_waits_for_the_next";

/// The test of a journal's state and marks kept through retention.
const KEPT: &str = "retention::a_retention_keeps_the_last_state_and_the_first_marks";
/// The test of a backup crashed as soon as it served.
const SERVED: &str = "driver::lasting::a_backup_opened_again_after_a_crash_serves_nothing_older";
/// The test of when a delivered entry is told durable.
const TOLD: &str = "driver::lasting::a_delivered_entry_is_told_durable_once_its_sync_returns";
/// The test of a deposed primary opened again in place.
const DEPOSED: &str = "driver::lasting::a_primary_deposed_opens_again_through_what_lasts";
/// The test of a log service member opened again after a crash.
const MEMBER: &str = "service::a_member_opened_again_after_a_crash_tells_no_less_committed";
/// The test of a primary killed after serving, made again.
const KILLED: &str = "driver::lasting::a_primary_killed_after_serving_serves_again_only_once_rejoined";
/// The test of a backup made again rejoining once it hears its primary.
const REJOINS: &str = "rejoin::a_backup_made_again_rejoins_once_it_hears_its_primary";
/// The test of a checkpoint taken while a user is made, then a kill.
const MADE: &str = "killed::a_checkpoint_while_a_user_is_made_never_loses_it_to_a_kill";

/// The test of a whole group stopped at once after retention.
const WHOLE: &str = "whole_group::a_whole_group_stopped_at_once_after_retention_serves_again";

/// Each mechanism taken away, which its test must then fail.
pub const DURABLE: [Mutation; 29] = [
    Mutation {
        name: "journal-sync-under-the-lock",
        package: Package::Replication,
        breaks: "a driver waits for its journal's sync holding its lock, so a slow disk holds its ticks, heartbeats and appends",
        file: "replication/src/driver/durable.rs",
        original: "                Ok(Some(wait)) => wait,",
        replacement: "                Ok(Some(wait)) => {\n                    wait()?;\n                    Box::new(|| Ok(()))\n                }",
        integration: &[BEATS],
        unit: &[],
    },
    Mutation {
        name: "journal-synced-on-the-inputs-job",
        package: Package::Replication,
        breaks: "the job taking a driver's ticks syncs its journal too, so a slow disk holds its next tick",
        file: "replication/src/driver/job.rs",
        original: "        let moved = self.driver.move_inputs();",
        replacement: "        let moved = self.driver.move_on();",
        integration: &[OWN_JOB],
        unit: &[],
    },
    Mutation {
        name: "sync-job-never-asked",
        package: Package::Replication,
        breaks: "the job making a driver's journal durable is never asked for, so nothing is made durable on it",
        file: "replication/src/driver/job.rs",
        original: "            db.request_job(self.sync, Duration::ZERO);",
        replacement: "            let _unasked = self.sync;",
        integration: &[OWN_JOB],
        unit: &[],
    },
    Mutation {
        name: "truncated-flight-told-durable",
        package: Package::Replication,
        breaks: "a record whose position was written again while its sync flew is told durable, the record written again not yet so",
        file: "replication/src/journal.rs",
        original: "        self.cut_in_flight |= !self.flight.0.is_empty();\n        self.write(&entry)",
        replacement: "        self.write(&entry)",
        integration: &[FLIES],
        unit: &[],
    },
    Mutation {
        name: "flight-unsynced-at-once",
        package: Package::Replication,
        breaks: "a sync made at once while one flies, writing nothing new, syncs nothing, yet tells the flying records durable",
        file: "replication/src/journal.rs",
        original: "        if let Some(through) = self.unsynced.or(self.flight.1) {",
        replacement: "        if let Some(through) = self.unsynced {",
        integration: &[FLIES],
        unit: &[],
    },
    Mutation {
        name: "retention-cut-before-durable",
        package: Package::Replication,
        breaks: "a retention cuts the log before it is durable, so a crash leaves a journal that does not say so",
        file: "replication/src/journal.rs",
        original: "            self.cut = Some(kept);",
        replacement: "            self.log.truncate_before(kept)?;",
        integration: &["retention::a_journal_lets_records_go_with_its_segments"],
        unit: &[],
    },
    Mutation {
        name: "retention-cuts-the-state",
        package: Package::Replication,
        breaks: "a retention cuts the journal's last state, so a whole group stopped at once comes back recovering and never serves",
        file: "replication/src/journal.rs",
        original: "            self.keep_state(kept)?;\n",
        replacement: "",
        integration: &[KEPT, WHOLE],
        unit: &[],
    },
    Mutation {
        name: "state-written-at-every-retention",
        package: Package::Replication,
        breaks: "a retention writes the state again though its entry is past the cut",
        file: "replication/src/journal.rs",
        original: ".filter(|(at, _)| *at < kept)",
        replacement: "",
        integration: &[KEPT],
        unit: &[],
    },
    Mutation {
        name: "state-written-not-placed",
        package: Package::Replication,
        breaks: "a journal forgets where it wrote its state, so a retention writes an older state again past the cut",
        file: "replication/src/journal.rs",
        original: "        self.state = self.unsynced.map(|at| (at, state.to_vec()));\n",
        replacement: "",
        integration: &[KEPT],
        unit: &[],
    },
    Mutation {
        name: "opened-state-not-placed",
        package: Package::Replication,
        breaks: "a journal opened does not know where its state was written, so its first retention cuts it",
        file: "replication/src/journal.rs",
        original: "            state: places.state.zip(recovered.state.clone()),",
        replacement: "            state: None,",
        integration: &[KEPT],
        unit: &[],
    },
    Mutation {
        name: "marked-record-cut-past-its-mark",
        package: Package::Replication,
        breaks: "a record marked as it was written begins at itself, so a retention keeping it first cuts its mark",
        file: "replication/src/journal.rs",
        original: "marked.map_or(wrote, |(_, mark)| mark)",
        replacement: "wrote",
        integration: &[KEPT],
        unit: &[],
    },
    Mutation {
        name: "first-entry-mark-dropped",
        package: Package::Replication,
        breaks: "a journal whose log begins at a mark drops it, though the record after says it is its",
        file: "replication/src/journal.rs",
        original: "        recovered.marks.insert(Lsn(position), mark);",
        replacement: "        drop(mark);",
        integration: &[KEPT],
        unit: &[],
    },
    Mutation {
        name: "delivered-past-the-watermark",
        package: Package::Replication,
        breaks: "a backup's database is given records before the entry saying so is durable, so a crash opens it serving less",
        file: "replication/src/driver/durable.rs",
        original: "        let through = self.asked.min(self.lasting);",
        replacement: "        let through = self.asked;",
        integration: &[SERVED],
        unit: &[],
    },
    Mutation {
        name: "delivered-flown-told-durable",
        package: Package::Replication,
        breaks: "an entry written while a sync flies is told durable as that sync ends, though the sync never covered it",
        file: "replication/src/journal.rs",
        original: "        self.delivered.2 = self.delivered.2.max(self.delivered.1);",
        replacement: "        self.delivered.2 = self.delivered.0;",
        integration: &[TOLD],
        unit: &[],
    },
    Mutation {
        name: "deposed-opened-unsynced",
        package: Package::Replication,
        breaks: "a deposed primary's database is opened again before its journal is made durable, so it serves less than it served",
        file: "replication/src/driver/effects.rs",
        original: "        if unsynced {\n            self.make_durable()?;\n        }",
        replacement: "        let _unasked = unsynced;",
        integration: &[DEPOSED],
        unit: &[],
    },
    Mutation {
        name: "member-tells-its-relay-alone",
        package: Package::Replication,
        breaks: "a backup member opened again after a crash tells the position its relay's file names, less than it told",
        file: "replication/src/service/member.rs",
        original: "{ self.relay.state().through.max(self.driver.positions().1) }",
        replacement: "{ self.relay.state().through }",
        integration: &[MEMBER],
        unit: &[],
    },
    Mutation {
        name: "rejoined-before-holding",
        package: Package::Replication,
        breaks: "a replica made again serves as soon as it is told rejoined, its database holding less than its group committed",
        file: "replication/src/driver/rejoin.rs",
        original: "            && self.holds >= through",
        replacement: "            && through >= Lsn(0)",
        integration: &[KILLED],
        unit: &[],
    },
    Mutation {
        name: "login-taken-while-rejoining",
        package: Package::Replication,
        breaks: "a replica made again takes logins before it has rejoined its group, serving an older state than it served",
        file: "replication/src/driver/log.rs",
        original: "        if self.driver.rejoining() { Err(super::rejoin::not_rejoined()) } else { Ok(()) }",
        replacement: "        Ok(())",
        integration: &[KILLED],
        unit: &[],
    },
    Mutation {
        name: "rejoined-unheard",
        package: Package::Replication,
        breaks: "a backup made again tells itself rejoined in the view it held before it hears that view's primary",
        file: "replication/src/vr/rejoin.rs",
        original: "        if !normal || rejoin.told == Some(view) || !(entered || rejoin.heard) {",
        replacement: "        if !normal || rejoin.told == Some(view) {",
        integration: &[REJOINS],
        unit: &[],
    },
    Mutation {
        name: "plugin-delivered-told-as-written",
        package: Package::Replication,
        breaks: "a plug-in's journal tells a delivered position durable as it is written, before a sync makes it so",
        file: "replication/src/plugin/journal.rs",
        original: "        self.delivered.0 = self.delivered.0.max(through);\n",
        replacement: "        self.delivered.0 = self.delivered.0.max(through);\n        self.delivered.1 = self.delivered.0;\n",
        integration: &[],
        unit: &["plugin::tests::a_plugin_journal_tells_a_delivered_entry_durable_once_synced"],
    },
    Mutation {
        name: "checkpoint-past-a-definition-in-flight",
        package: Package::Replication,
        breaks: "a checkpoint records an image past a definition's record before its change is published, so a kill loses it",
        file: "src/db/checkpoint/taking.rs",
        original: "            if !current.tx.building() && !current.tx.is_defining() {",
        replacement: "            if !current.tx.building() {",
        integration: &[MADE],
        unit: &[],
    },
    Mutation {
        name: "clean-close-held",
        package: Package::Turboreld,
        breaks: "a member stopped cleanly and started again alone of its group takes no login, never rejoining",
        file: "server/src/replication.rs",
        original: "        if self.driver.closed_clean().is_ok() {",
        replacement: "        if self.driver.closed_clean().is_err() {",
        integration: &["taken_out::a_member_taken_out_grows_back_to_three"],
        unit: &[],
    },
    Mutation {
        name: "truncation-keeps-a-guessed-start",
        package: Package::Replication,
        breaks: "a journal cut before a truncation keeps the start it guessed from its first record, so it refuses its own log",
        file: "replication/src/journal.rs",
        original: "    recovered.first = recovered.first.min(Lsn(after));\n",
        replacement: "",
        integration: &["retention::a_journal_cut_before_a_truncation_opens_from_its_retention"],
        unit: &[],
    },
    Mutation {
        name: "journal-fenced-by-its-first-service",
        package: Package::Replication,
        breaks: "a group's journal is made through its first service's files, so once deposed it never begins a segment",
        file: "replication/src/driver/log/storage.rs",
        original: "FileLog::create(Arc::clone(place.lasting),",
        replacement: "FileLog::create(Arc::clone(place.fs),",
        integration: &["capped::a_deposed_primary_s_journal_begins_segments_after_it_is_opened_again"],
        unit: &[],
    },
    Mutation {
        name: "rejoin-counts-a-view-entered-before-opening",
        package: Package::Replication,
        breaks: "a replica made again that became a view's primary before its database opened is never told rejoined",
        file: "replication/src/vr/rejoin.rs",
        original: " && self.rejoin.made_normal_in == Some(self.view);",
        replacement: ";",
        integration: &["rejoin::a_primary_of_a_view_entered_before_its_database_opened_rejoins"],
        unit: &[],
    },
    Mutation {
        name: "journal-begins-again-after-a-truncation",
        package: Package::Replication,
        breaks: "a record read after a truncation emptied the journal sets where it begins again, so a missing record is not found",
        file: "replication/src/journal.rs",
        original: "    if !places.begun && position",
        replacement: "    if recovered.records.is_empty() && position",
        integration: &["retention::a_journal_cut_before_a_truncation_still_refuses_a_gap"],
        unit: &[],
    },
    Mutation {
        name: "retention-of-every-record-cuts-nothing",
        package: Package::Replication,
        breaks: "a retention letting every record go cuts nothing, so a quiet member at its limit keeps its log",
        file: "replication/src/journal.rs",
        original: "self.written.values().next().copied().or(self.unsynced)",
        replacement: "self.written.values().next().copied()",
        integration: &["retention::a_retention_letting_every_record_go_cuts_the_log"],
        unit: &[],
    },
    Mutation {
        name: "truncation-below-a-retention-taken",
        package: Package::Replication,
        breaks: "a truncation below a retention read moves the journal's start back past what its log let go",
        file: "replication/src/journal.rs",
        original: "(after >= places.retained)",
        replacement: "(after >= 0)",
        integration: &["retention::a_truncation_below_a_retention_is_refused"],
        unit: &[],
    },
    Mutation {
        name: "node-values-read-before-the-turn",
        package: Package::Turborel,
        breaks: "a service begun in place reads the node's values before it holds the turn, so a value set meanwhile is lost",
        file: "src/db/database/service.rs",
        original: "        service_paused();\n        let _turn = self.take_turn()?;\n        // [DESIGN] RULES.md D4316. What the service ending carries over is\n        // read once the turn is held, so no change made meanwhile is lost.\n        let now = self.snapshot()?;\n",
        replacement: "        let now = self.snapshot()?;\n        service_paused();\n        let _turn = self.take_turn()?;\n",
        integration: &["reopen_changes::node_values_set_while_a_database_is_opened_again_hold"],
        unit: &[],
    },
];
