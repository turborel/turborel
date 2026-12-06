//! The mutations of a cluster's sizes that its settings give (R-TEST-9,
//! RULES.md D3920, D3922, D3928): a read that asks the default whatever
//! CLUSTER.REQUEST_BYTES says, a page node whose ranges each take the
//! whole STORAGE.CACHE_BYTES or keep their first share, a compute node's
//! cache counted in no budget, and a copy's parents followed only 64 deep.

use super::super::{Mutation, Package};

/// The test of the store caches' shares.
const CACHES: &str = "cluster::tests::tuned::store_caches_share_the_nodes_cache_bytes_in_its_budget";
/// The page node's caches.
const CACHED: &str = "server/src/cluster/pages/cached.rs";

/// The mutations of a cluster's sizes that its settings give.
pub const CLUSTER_TUNED: [Mutation; 5] = [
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
];
