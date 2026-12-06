//! The mutations of the commit path (RULES.md R-TEST-9, D740, D795, D796,
//! D3830, D3832) cover group commit's reach and marks, the durable timestamp's
//! waiters woken alone, the shared collection state an end leaves as it
//! is, blocks filed after a publish published by it, and the worker a
//! statement gives up while it waits for the log's sync or a lock.

use super::super::{Mutation, Package};

/// The server's test of commits past its workers waiting for one sync.
const SYNCED: &str = "synced_commits::commits_past_the_workers_wait_for_one_sync_together";
/// The server's test of row waiters past its workers.
const LOCKED: &str = "locked_waits::waiters_past_the_workers_leave_the_holder_a_worker_to_commit";
/// The server's test of table-lock waiters past its workers.
const TABLE_LOCKED: &str = "locked_waits::table_lock_waiters_past_the_workers_leave_the_holder_a_worker_to_commit";

/// Mechanisms whose removal must fail the commit path's requirements.
pub const COMMIT_PATH: [Mutation; 13] = [
    Mutation {
        name: "commit-path-group-claims-past-its-sync",
        package: Package::Core,
        breaks: "a group's leader claims every commit queued durable, those whose records its sync never reached among them",
        file: "src/txn/group.rs",
        original: ".partition(|q| same(&q.log, &log) && q.lsn < reach);",
        replacement: ".partition(|q| same(&q.log, &log));",
        integration: &[],
        unit: &["txn::group::tests::commits_that_come_during_a_sync_share_the_next"],
    },
    Mutation {
        name: "commit-path-group-marks-nothing",
        package: Package::Core,
        breaks: "a group's sync marks none of its commits durable, so the durable timestamp never moves past them",
        file: "src/txn/group.rs",
        original: "            self.clock.end_syncs(covered.iter().map(|q| q.at));\n",
        replacement: "",
        integration: &[],
        unit: &["txn::group::tests::commits_that_come_during_a_sync_share_the_next"],
    },
    Mutation {
        name: "commit-path-durable-wakes-no-one",
        package: Package::Core,
        breaks: "the durable timestamp moves and wakes none of its waiters, each then sleeping out its poll",
        file: "src/txn/clock.rs",
        original: "        if moved && self.waiting.load(Ordering::SeqCst) > 0 {",
        replacement: "        if false && moved && self.waiting.load(Ordering::SeqCst) > 0 {",
        integration: &[],
        unit: &["txn::clock::tests::a_waiter_is_woken_once_its_timestamp_is_durable"],
    },
    Mutation {
        name: "commit-path-publish-files-nothing",
        package: Package::Core,
        breaks: "a publish leaves the blocks filed after it unpublished, each appender waiting out its poll and none publishing it (D796)",
        file: "src/disk/block.rs",
        original: "            while let Some((end, thread)) = parking.remove(&at) {",
        replacement: "            while let Some((end, thread)) = parking.remove(&u64::MAX) {",
        integration: &[],
        unit: &["disk::block::publish::a_publish_publishes_the_filed_blocks_that_follow_it"],
    },
    Mutation {
        name: "commit-path-publish-settles-nothing",
        package: Package::Core,
        breaks: "a publish never looks for blocks filed after it (D796)",
        file: "src/disk/block.rs",
        original: "        if self.parked.load(Ordering::SeqCst) == 0 {\n            return;\n        }\n        let mut woken",
        replacement: "        if self.parked.load(Ordering::SeqCst) < usize::MAX {\n            return;\n        }\n        let mut woken",
        integration: &[],
        unit: &["disk::block::publish::a_publish_publishes_the_filed_blocks_that_follow_it"],
    },
    Mutation {
        name: "commit-path-noted-never-filed",
        package: Package::Core,
        breaks: "a table not yet due is never filed as awaiting collection, so no later end collects it (D795)",
        file: "src/txn/collect.rs",
        original: "(Some(true), Some(true)) | (None, Some(false))",
        replacement: "(Some(true), _) | (None, Some(false))",
        integration: &["collection::a_busy_table_is_collected_a_batch_of_commits_at_a_time"],
        unit: &[],
    },
    Mutation {
        name: "commit-path-awaiting-never-stored",
        package: Package::Core,
        breaks: "whether tables await collection is never stored, so the maintenance pass is never asked for them (D795, D920)",
        file: "src/txn/collect.rs",
        original: "        if self.tx.awaiting.load(Ordering::Relaxed) != now {",
        replacement: "        if false && self.tx.awaiting.load(Ordering::Relaxed) != now {",
        integration: &["collection::reading_ends_leave_collection_to_the_maintenance_pass"],
        unit: &[],
    },
    Mutation {
        name: "commit-path-long-wait-begins-untold",
        package: Package::Core,
        breaks: "a thread's host is never told a long wait begins, so a server keeps its worker through the wait (D3830)",
        file: "src/threads/waits.rs",
        original: "        && within(|w| w.saturating_add(1)) == 1\n    {\n        (told.begins)(kind);\n",
        replacement: "        && within(|w| w.saturating_add(1)) == 1\n    {\n",
        integration: &[],
        unit: &["threads::waits::tests::a_thread_tells_its_host_around_a_long_wait"],
    },
    Mutation {
        name: "commit-path-inner-wait-told",
        package: Package::Core,
        breaks: "a wait within another is told its host as it begins, so a server gives up a permit it no longer holds and never takes the outer one again (D3832)",
        file: "src/threads/waits.rs",
        original: "within(|w| w.saturating_add(1)) == 1",
        replacement: "within(|w| w.saturating_add(1)) >= 1",
        integration: &[],
        unit: &["threads::waits::tests::a_thread_tells_its_host_around_a_long_wait"],
    },
    Mutation {
        name: "commit-path-sync-wait-keeps-the-worker",
        package: Package::Server,
        breaks: "a commit waiting for the log's sync keeps its worker, so no more commits wait for one sync than SERVER.WORKERS allows (D3830)",
        file: "server/src/limit/waits.rs",
        original: "        if gives {\n            kept.permit.release();\n        }\n",
        replacement: "",
        integration: &[SYNCED],
        unit: &[],
    },
    Mutation {
        name: "commit-path-sync-wait-not-asked",
        package: Package::Server,
        breaks: "a worker never asks the engine to tell it of its requests' long waits, so a commit keeps its worker through the wait (D3830)",
        file: "server/src/limit/waits.rs",
        original: "        set_long_wait(Some(TOLD));\n",
        replacement: "        set_long_wait(Some(TOLD).filter(|_| false));\n",
        integration: &[SYNCED],
        unit: &[],
    },
    Mutation {
        name: "commit-path-row-wait-keeps-the-worker",
        package: Package::Server,
        breaks: "a statement waiting for a row another transaction changed keeps its worker, so waiters as many as the workers leave the holder none to commit with (D3832)",
        file: "src/txn/row_waits.rs",
        original: "        threads::wait_begins(WaitKind::Lock);\n",
        replacement: "",
        integration: &[LOCKED],
        unit: &[],
    },
    Mutation {
        name: "commit-path-table-wait-keeps-the-worker",
        package: Package::Server,
        breaks: "a statement waiting for a table's lock keeps its worker, so waiters as many as the workers leave the holder none to commit with (D3832)",
        file: "src/txn/locks.rs",
        original: "            threads::wait_begins(WaitKind::Lock);\n",
        replacement: "",
        integration: &[TABLE_LOCKED],
        unit: &[],
    },
];
