//! The mutations of the commit path (RULES.md R-TEST-9, D740, D795, D796,
//! D3830) cover group commit's reach and marks, the durable timestamp's
//! waiters woken alone, the shared collection state an end leaves as it
//! is, blocks filed after a publish published by it, and the worker a
//! commit gives up while it waits for the log's sync.

use super::super::{Mutation, Package};

/// The server's test of commits past its workers waiting for one sync.
const SYNCED: &str = "synced_commits::commits_past_the_workers_wait_for_one_sync_together";

/// Mechanisms whose removal must fail the commit path's requirements.
pub const COMMIT_PATH: [Mutation; 10] = [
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
        name: "commit-path-sync-wait-begins-untold",
        package: Package::Core,
        breaks: "a thread's host is never told its commit's wait for the log's sync begins, so a server keeps its worker through the wait (D3830)",
        file: "src/threads/syncing.rs",
        original: "    (told.begins)();\n",
        replacement: "",
        integration: &[],
        unit: &["threads::syncing::tests::a_thread_tells_its_host_around_a_wait_for_the_sync"],
    },
    Mutation {
        name: "commit-path-sync-wait-keeps-the-worker",
        package: Package::Server,
        breaks: "a commit waiting for the log's sync keeps its worker, so no more commits wait for one sync than SERVER.WORKERS allows (D3830)",
        file: "server/src/limit/syncs.rs",
        original: "        if gives {\n            permit.release();\n        }\n",
        replacement: "",
        integration: &[SYNCED],
        unit: &[],
    },
    Mutation {
        name: "commit-path-sync-wait-not-asked",
        package: Package::Server,
        breaks: "a worker never asks the engine to tell it of its requests' waits for the log's sync, so a commit keeps its worker through the wait (D3830)",
        file: "server/src/limit/syncs.rs",
        original: "        set_sync_wait(Some(TOLD));\n",
        replacement: "        set_sync_wait(Some(TOLD).filter(|_| false));\n",
        integration: &[SYNCED],
        unit: &[],
    },
];
