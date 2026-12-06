//! The mutations of a cluster closed to certificates naming no role doing
//! what an open one does: STATUS bound to the asker's ranges again, a log
//! node refused STATUS, STATUS of a range the node's own certificate does
//! not bind answered, a seed's request taken of any role or range, a page
//! node's seed refused, a seed's claim taken over a writer's, its appends
//! taken under any claim or its syncs of any group, and the claim it took
//! not kept (RULES.md R-TEST-9, D3880, D3881).

use super::super::{Mutation, Package};

/// The unit tests of STATUS of any range.
const ANY_RANGE: &str = "cluster::roles::tests::the_writer_of_any_range_is_asked_by_any_node";
/// The unit tests of a page node's requests taken as a seed.
const SEEDING: &str = "cluster::roles::tests::a_page_nodes_claim_append_and_sync_are_taken_only_as_a_seed";
/// The unit tests of what the hub takes of a seed.
const SEEDS: &str = "cluster::roles::seeds::tests::a_seed_claims_only_a_range_unclaimed_and_writes_under_its_own_claim";
/// The test of a closed node finding another range's writer.
const WRITER: &str = "cluster::tests::closed::a_closed_node_finds_the_writer_of_a_range_it_is_not_bound_to";
/// The test of a closed page node's seed.
const SEED: &str = "cluster::tests::closed::a_closed_page_node_seeds_a_range_and_claims_no_other";
/// The tests of certificates bound to ranges over a cluster's links.
const CERTIFIED: &str = "cluster::tests::certified::a_certificate_bound_to_ranges_is_refused_every_other";

/// The mutations of a closed cluster's redirects and seeds, in the order
/// they run.
pub const CLOSED_CLUSTER: [Mutation; 9] = [
    Mutation {
        name: "closed-status-bound",
        package: Package::Server,
        breaks: "STATUS is bound to the asker's ranges, so a node finds no writer of a range it is not bound to",
        file: "server/src/cluster/roles.rs",
        original: "        if of_any_range(request) {",
        replacement: "        if false && of_any_range(request) {",
        integration: &[],
        unit: &[ANY_RANGE, WRITER, CERTIFIED],
    },
    Mutation {
        name: "closed-status-of-log",
        package: Package::Server,
        breaks: "a log node is refused STATUS, so it sends no client on",
        file: "server/src/cluster/roles.rs",
        original: "        Request::Status { .. } => (\"STATUS\", &[Log, Compute, Follower, Pages]),",
        replacement: "        Request::Status { .. } => (\"STATUS\", &[Compute, Follower, Pages]),",
        integration: &[],
        unit: &["cluster::roles::tests::each_request_is_asked_by_the_roles_of_its_table", ANY_RANGE, WRITER],
    },
    Mutation {
        name: "closed-status-own-unbound",
        package: Package::Server,
        breaks: "a node answers STATUS of a range its own certificate does not bind",
        file: "server/src/cluster/roles.rs",
        original: "            return self.role_refused(what, askers).or_else(|| self.bindings.own_refused(group));",
        replacement: "            return self.role_refused(what, askers);",
        integration: &[],
        unit: &[ANY_RANGE, CERTIFIED],
    },
    Mutation {
        name: "seed-any-role",
        package: Package::Server,
        breaks: "a CLAIM, APPEND or SYNC of any role or range is taken as a seed",
        file: "server/src/cluster/roles.rs",
        original: "        asked_by_seed(request) && self.refused((asked(request).0, &[CertifiedRole::Pages]), request.group()).is_none()",
        replacement: "        asked_by_seed(request)",
        integration: &[],
        unit: &[SEEDING],
    },
    Mutation {
        name: "seed-refused",
        package: Package::Server,
        breaks: "a page node's seed is refused its claim, so a range seeded never opens",
        file: "server/src/replication/net/hub.rs",
        original: "            && !admission.seeding(&request)",
        replacement: "            && true",
        integration: &[],
        unit: &[SEED],
    },
    Mutation {
        name: "seed-claim-over-writer",
        package: Package::Server,
        breaks: "a seed claims a range a writer has claimed, fencing it",
        file: "server/src/cluster/roles/seeds.rs",
        original: "                    && status.epoch > 0",
        replacement: "                    && false",
        integration: &[],
        unit: &[SEEDS, SEED],
    },
    Mutation {
        name: "seed-append-any-claim",
        package: Package::Server,
        breaks: "a page node appends under a writer's claim, its nonce told by STATUS",
        file: "server/src/cluster/roles/seeds.rs",
        original: "                if kept == Some((*epoch, *nonce)) {",
        replacement: "                if true {",
        integration: &[],
        unit: &[SEEDS, SEED],
    },
    Mutation {
        name: "seed-sync-unclaimed",
        package: Package::Server,
        breaks: "a page node syncs a group no seed of it claimed",
        file: "server/src/cluster/roles/seeds.rs",
        original: "                if kept.is_some() {",
        replacement: "                if true {",
        integration: &[],
        unit: &[SEEDS],
    },
    Mutation {
        name: "seed-claim-not-kept",
        package: Package::Server,
        breaks: "the claim a seed took is not kept, so its appends are refused and the seed never ends",
        file: "server/src/cluster/roles/seeds.rs",
        original: "                    self.claims.lock().unwrap_or_else(PoisonError::into_inner).insert(group, (at.0, *nonce));",
        replacement: "                    let _unused = (at, nonce);",
        integration: &[],
        unit: &[SEEDS, SEED],
    },
];
