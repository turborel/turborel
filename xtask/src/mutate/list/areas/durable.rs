//! The mutations of a replica's journal made durable apart from its ticks
//! (RULES.md R-TEST-9, D1635 to D1637). The sync waits with no lock held,
//! on a job of its own. A record truncated while its sync flies waits for
//! the next, and a retention's cut waits for a sync. A retention never
//! cuts the journal's last state or the mark of its first record kept
//! (D3500).

use super::super::{Mutation, Package};

/// The test of a primary beating while its journal syncs.
const BEATS: &str = "durable::a_primary_beats_and_appends_while_its_journal_syncs";
/// The test of the sync's own job.
const OWN_JOB: &str = "durable::a_drivers_journal_is_made_durable_on_its_own_job";
/// The test of a record truncated while its sync flies.
const FLIES: &str = "durable::a_record_truncated_while_its_sync_flies_waits_for_the_next";

/// The test of a journal's state and marks kept through retention.
const KEPT: &str = "retention::a_retention_keeps_the_last_state_and_the_first_marks";
/// The test of a whole group stopped at once after retention.
const WHOLE: &str = "whole_group::a_whole_group_stopped_at_once_after_retention_serves_again";

/// Each mechanism taken away, which its test must then fail.
pub const DURABLE: [Mutation; 12] = [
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
];
