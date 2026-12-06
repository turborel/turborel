//! The mutations of a cluster's sizes and waits that its settings give or
//! derive (R-TEST-9, RULES.md D3920, D3922, D3923, D3928): a read that
//! asks the default whatever CLUSTER.REQUEST_BYTES says, a page node whose
//! ranges each take the whole STORAGE.CACHE_BYTES or keep their first
//! share, a compute node's cache counted in no budget, a copy's parents
//! followed only 64 deep, a compute node's start waiting its old count of
//! ticks whatever CLUSTER.LOG_WAIT_MS says, a copy awaited one request's
//! wait, a group of one given one view timeout to serve, and a replica's
//! job backing off to its old count of intervals.

use super::super::{Mutation, Package};

/// The test of the store caches' shares.
const CACHES: &str = "cluster::tests::tuned::store_caches_share_the_nodes_cache_bytes_in_its_budget";
/// The test of the waits CLUSTER.LOG_WAIT_MS gives.
const LOG_WAITS: &str = "cluster::tests::tuned::the_waits_follow_the_log_wait_set";
/// The page node's caches.
const CACHED: &str = "server/src/cluster/pages/cached.rs";

/// The mutations of a cluster's sizes and waits that its settings give or
/// derive.
pub const CLUSTER_TUNED: [Mutation; 9] = [
    Mutation {
        name: "request-bytes-ignored",
        package: Package::Server,
        breaks: "a node's client asks the log nodes for the default bytes whatever CLUSTER.REQUEST_BYTES says",
        file: "server/src/cluster/client.rs",
        original: "        self.read(from, self.request_bytes)\n",
        replacement: "        self.read(from, crate::settings::cluster::DEFAULT_REQUEST_BYTES)\n",
        integration: &[],
        unit: &["cluster::tests::tuned::a_read_asks_for_the_request_bytes_set"],
    },
    Mutation {
        name: "range-caches-not-shared",
        package: Package::Server,
        breaks: "each range of a page node takes the whole STORAGE.CACHE_BYTES, so the node holds it once for each range",
        file: CACHED,
        original: "total.checked_div(ranges.max(1)).unwrap_or(total).max(CHUNK_BYTES)",
        replacement: "total.max(CHUNK_BYTES).max(ranges)",
        integration: &[],
        unit: &[CACHES],
    },
    Mutation {
        name: "range-cache-never-resized",
        package: Package::Server,
        breaks: "a range's cache keeps the share it opened with, whatever STORAGE.CACHE_BYTES becomes",
        file: CACHED,
        original: "            open.fs.resize_cache(Some(share))?;\n",
        replacement: "",
        integration: &[],
        unit: &[CACHES],
    },
    Mutation {
        name: "compute-cache-unbudgeted",
        package: Package::Server,
        breaks: "a compute node's store cache is counted in no memory budget",
        file: "server/src/cluster/compute.rs",
        original: "StoreOptions { cache_bytes: config.cache_bytes, local, budget: Some(db.memory_budget()?) }",
        replacement: "StoreOptions { cache_bytes: config.cache_bytes, local, budget: None }",
        integration: &[],
        unit: &[CACHES],
    },
    Mutation {
        name: "copies-followed-64-deep",
        package: Package::Server,
        breaks: "a copy's parents are followed 64 deep only, so a deeper copy is refused its oldest parents' objects",
        file: "server/src/cluster/pages/spaces.rs",
        original: "    while let Some(parent) = parent_of(&at)? {\n",
        replacement: "    while let Some(parent) = parent_of(&at)?.filter(|_| spaces.len() < 64) {\n",
        integration: &[],
        unit: &["cluster::pages::spaces::tests::a_copys_parents_are_followed_to_the_first"],
    },
    Mutation {
        name: "start-patience-counted-in-ticks",
        package: Package::Server,
        breaks: "a compute node waits 600 ticks at each step of its start whatever CLUSTER.LOG_WAIT_MS says",
        file: "server/src/cluster.rs",
        original: "        patience: log_wait(db),\n",
        replacement: "        patience: tick(db).saturating_mul(600),\n",
        integration: &[],
        unit: &[LOG_WAITS],
    },
    Mutation {
        name: "copy-awaited-one-wait",
        package: Package::Server,
        breaks: "a copy of a range is awaited one request's wait, not one for the parent's replay and one for making it",
        file: "server/src/replication/net/asking.rs",
        original: "        self.wait.saturating_mul(times)\n",
        replacement: "        self.wait\n",
        integration: &[],
        unit: &[LOG_WAITS],
    },
    Mutation {
        name: "group-of-one-served-in-one-timeout",
        package: Package::Server,
        breaks: "a node made a group of one is given one view timeout to serve, none for turns run late",
        file: "server/src/replication/grouped.rs",
        original: "view_timeout.saturating_mul(SERVE_TIMEOUTS)",
        replacement: "view_timeout",
        integration: &[],
        unit: &["replication::tests::the_waits_follow_the_view_timeout"],
    },
    Mutation {
        name: "replica-job-backs-off-64-intervals",
        package: Package::Replication,
        breaks: "a replica's job doubles its waits up to 64 intervals, not a view timeout",
        file: "replication/src/driver/job.rs",
        original: "    every.saturating_mul(u32::try_from(MOST_WAITS).unwrap_or(u32::MAX))\n",
        replacement: "    every.saturating_mul(64)\n",
        integration: &[],
        unit: &["driver::job::tests::the_longest_wait_is_a_view_timeout_of_the_interval"],
    },
];
