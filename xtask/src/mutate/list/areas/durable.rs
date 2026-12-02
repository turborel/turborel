//! The mutations of a replica's journal made durable apart from its ticks
//! (RULES.md R-TEST-9, D1635 to D1637). The sync waits with no lock held,
//! on a job of its own. A record truncated while its sync flies waits for
//! the next, and a retention's cut waits for a sync.

use super::super::{Mutation, Package};

/// The test of a primary beating while its journal syncs.
const BEATS: &str = "durable::a_primary_beats_and_appends_while_its_journal_syncs";
/// The test of the sync's own job.
const OWN_JOB: &str = "durable::a_drivers_journal_is_made_durable_on_its_own_job";
/// The test of a record truncated while its sync flies.
const FLIES: &str = "durable::a_record_truncated_while_its_sync_flies_waits_for_the_next";

/// Each mechanism taken away, which its test must then fail.
pub const DURABLE: [Mutation; 6] = [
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
];
