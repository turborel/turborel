//! The mutations of what a cluster's nodes show and refuse (R-TEST-9,
//! RULES.md D3550 to D3553). Of a compute node, a copy of its range let be
//! made, or refused as another failure, and its range shown claiming once
//! it serves. Of the views, their rows shown to every user, and addresses
//! to a monitor or an operator. Of a log node, a range no writer claimed
//! shown serving, and its groups' views and primaries never kept. Of a
//! link, an answer never noted as heard.

use super::super::{Mutation, Package};

/// The test of the rows each kind of node shows.
const ROWS: &str = "cluster::tests::shown::each_kind_of_node_shows_the_cluster_as_it_knows_it";
/// The test of who sees the rows and their addresses.
const SEEN: &str = "cluster::tests::shown::the_cluster_views_show_addresses_to_the_owner_alone_of_those_that_see_them";
/// The regression test of a copy refused on a compute node.
const COPY: &str = "cluster::tests::shown::a_compute_node_refuses_a_copy_of_its_range";
/// The views' tables.
const VIEWS: &str = "server/src/cluster/shown.rs";

/// Each mechanism taken away, which its test must then fail.
pub const CLUSTER_VIEWS: [Mutation; 10] = [
    Mutation {
        name: "cluster-copy-admitted",
        package: Package::Server,
        breaks: "a copy of a range is made on its compute node, in memory, and lost as the node stops (RULES.md D3550)",
        file: "src/db/backup/copies.rs",
        original: "ok_or_else(no_store)?.store().admits_copy()?;",
        replacement: "ok_or_else(no_store)?;",
        integration: &[],
        unit: &[COPY],
    },
    Mutation {
        name: "counted-store-admits-every-copy",
        package: Package::Core,
        breaks: "a store's counts take the default and admit every copy, so a compute node's store makes a copy it loses (RULES.md D3550)",
        file: "src/disk/store/counts.rs",
        original: "        self.inner.admits_copy()",
        replacement: "        Ok(())",
        integration: &[],
        unit: &["disk::store::counts::tests::a_counted_store_admits_a_copy_as_its_store_does"],
    },
    Mutation {
        name: "cluster-copy-refused-as-misuse",
        package: Package::Server,
        breaks: "a copy refused on a compute node is told as a misuse, not as a feature not supported (RULES.md D3550)",
        file: "server/src/cluster/pages_target.rs",
        original: "            Code::Unsupported,",
        replacement: "            Code::Api,",
        integration: &[],
        unit: &[COPY],
    },
    Mutation {
        name: "cluster-views-seen-by-all",
        package: Package::Server,
        breaks: "a user granted no role sees the cluster's views (RULES.md D3553)",
        file: VIEWS,
        original: "(owner || seen.may_monitor() || seen.operates()).then_some(owner)",
        replacement: "Some(owner)",
        integration: &[],
        unit: &[SEEN],
    },
    Mutation {
        name: "cluster-node-addresses-to-all",
        package: Package::Server,
        breaks: "a monitor and an operator see the nodes' addresses (RULES.md D3553)",
        file: VIEWS,
        original: "shown(owner.then_some(node.address.as_str())),",
        replacement: "shown(Some(node.address.as_str())),",
        integration: &[],
        unit: &[SEEN],
    },
    Mutation {
        name: "cluster-range-addresses-to-all",
        package: Package::Server,
        breaks: "a monitor and an operator see a range's writer and page node (RULES.md D3553)",
        file: VIEWS,
        original: "shown(a.map(String::as_str).filter(|_| owner))",
        replacement: "shown(a.map(String::as_str))",
        integration: &[],
        unit: &[SEEN],
    },
    Mutation {
        name: "cluster-log-range-serving-unclaimed",
        package: Package::Server,
        breaks: "a log node shows a range no writer claimed serving (RULES.md D3552)",
        file: "server/src/cluster/logs/shown.rs",
        original: "if claim.is_some() { SERVING }",
        replacement: "if true { SERVING }",
        integration: &[],
        unit: &[ROWS],
    },
    Mutation {
        name: "cluster-log-groups-unwatched",
        package: Package::Server,
        breaks: "a log node keeps no epoch or view of its groups, so it knows no primary of a range (RULES.md D3552)",
        file: "server/src/cluster/logs.rs",
        original: "watch: Arc::new(GroupWatch(Arc::clone(&links))),",
        replacement: "watch: Arc::new(turborel_replication::driver::Unwatched),",
        integration: &[],
        unit: &[ROWS],
    },
    Mutation {
        name: "cluster-answer-unheard",
        package: Package::Server,
        breaks: "a node's link notes no answer, so no node is shown heard from (RULES.md D3551)",
        file: "server/src/replication/net/asking.rs",
        original: "= Some(Instant::now());",
        replacement: "= None;",
        integration: &[],
        unit: &[ROWS],
    },
    Mutation {
        name: "cluster-compute-never-serving",
        package: Package::Server,
        breaks: "a compute node that serves is shown claiming its range (RULES.md D3552)",
        file: "server/src/cluster/compute.rs",
        original: "        writer.serve_from(holds)?;\n        writer.serving.store(true, Ordering::Release);\n        writer.entered(Phase::Serving);\n",
        replacement: "        writer.serve_from(holds)?;\n        writer.serving.store(true, Ordering::Release);\n",
        integration: &[],
        unit: &[ROWS],
    },
];
