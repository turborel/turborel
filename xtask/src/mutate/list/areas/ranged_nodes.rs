//! The mutations of a node of several ranges, each a database of its own
//! (RULES.md R-TEST-9, D4120 to D4127). A Hello naming a range not let
//! into the range's database, or let name a database too, a client of no
//! capabilities checked in the node's database however it names another,
//! a range fenced and taken back at once, a range no longer named kept, a
//! range taken on with no look at the node's certificate, the node's own
//! settings not given to a range or its database settings given as
//! defaults, the hub reading a part in another range's database, and the
//! node's trust of local clients not carried to its ranges.

use super::super::{Mutation, Package};

/// The test of ranges served apart, taken and let go.
const APART: &str = "cluster::tests::ranged::each_range_is_a_database_of_its_own_taken_and_let_go_while_the_node_runs";
/// The test of a closed node's certificate binding its ranges.
const BOUND: &str = "cluster::tests::ranged::a_closed_nodes_certificate_binds_each_range_it_writes";
/// The test of one range failed over while the other serves.
const FAILED_OVER: &str = "cluster::tests::ranged_failover::one_range_fails_over_to_a_standby_while_the_other_serves";
/// The test of a follower of two ranges at one hub.
const ONE_HUB: &str = "cluster::tests::ranged_followed::a_follower_of_two_ranges_takes_each_ranges_parts_at_one_hub";
/// The program's test of a follower's and a standby's settings.
const FOLLOWED: &str = "cluster::followed::a_follower_and_a_standby_leave_the_databases_settings_to_the_log";
/// The program's test of clients sent to their range.
const ROUTED: &str = "cluster::routed::any_node_sends_a_client_to_its_range_as_ranges_split_and_merge";

/// The mutations of a node of several ranges, in the order they run.
pub const RANGED_NODES: [Mutation; 10] = [
    Mutation {
        name: "range-database-not-entered",
        package: Package::Server,
        breaks: "a Hello naming a range the node writes is sent on to the node itself",
        file: "server/src/native/routed.rs",
        original: "is_some_and(|served| served.database().written_range() == Some(range))",
        replacement: "is_some_and(|served| served.database().written_range() == Some(range + 1))",
        integration: &[],
        unit: &[APART],
    },
    Mutation {
        name: "range-and-database-both",
        package: Package::Server,
        breaks: "a Hello naming a range and a database both enters the range",
        file: "server/src/native/routed.rs",
        original: "    if database.is_some() {\n",
        replacement: "    if false && database.is_some() {\n",
        integration: &[],
        unit: &[APART],
    },
    Mutation {
        name: "unread-of-default-only",
        package: Package::Turboreld,
        breaks: "a client of no capabilities naming a range's database reads it, though it keeps bounds",
        file: "server/src/native/routed.rs",
        original: "        Some(name) => crate::databases::folded_name(name).ok().and_then(|name| services.named(&name)),",
        replacement: "        Some(_) => Some(services.clone()),",
        integration: &[ROUTED],
        unit: &[],
    },
    Mutation {
        name: "reaped-not-kept-out",
        package: Package::Server,
        breaks: "a range fenced by another writer is claimed back at the next tick",
        file: "server/src/cluster/ranged/watch.rs",
        original: "        self.stopped.lock().unwrap_or_else(PoisonError::into_inner).insert(range, gone);",
        replacement: "        drop(gone);",
        integration: &[],
        unit: &[FAILED_OVER],
    },
    Mutation {
        name: "unnamed-range-kept",
        package: Package::Server,
        breaks: "a range CLUSTER.RANGES no longer names is still written",
        file: "server/src/cluster/ranged/watch.rs",
        original: "            if !named.contains(&range) {",
        replacement: "            if named.is_empty() {",
        integration: &[],
        unit: &[APART],
    },
    Mutation {
        name: "added-range-unbound",
        package: Package::Server,
        breaks: "a range taken on is opened though the node's certificate does not bind it",
        file: "server/src/cluster/ranged.rs",
        original: "        ranged_fits(&self.home, &[range])?;",
        replacement: "        ranged_fits(&self.home, &[])?;",
        integration: &[],
        unit: &[BOUND],
    },
    Mutation {
        name: "range-not-given-node-settings",
        package: Package::Turboreld,
        breaks: "a range's database is not given the node's own settings",
        file: "server/src/cluster/ranged.rs",
        original: "                    db.set_setting(name, &listed.value)?;",
        replacement: "                    db.setting(name)?;",
        integration: &[FOLLOWED],
        unit: &[],
    },
    Mutation {
        name: "range-given-database-settings",
        package: Package::Turboreld,
        breaks: "a range's database takes the database settings given the node at start",
        file: "server/src/cluster/ranged.rs",
        original: "            (Source::Default, Source::Default) => {\n                if listed.definition.node && !same(&own.value, &listed.value) {",
        replacement: "            (Source::Default | Source::Database, Source::Default) => {\n                if !same(&own.value, &listed.value) {",
        integration: &[FOLLOWED],
        unit: &[],
    },
    Mutation {
        name: "hub-parts-of-another-range",
        package: Package::Server,
        breaks: "a follower's hub reads a part in the database of another range",
        file: "server/src/cluster/ranged/shown.rs",
        original: "        held.get(&group).map(|held| held.db.clone())",
        replacement: "        held.get(&group.wrapping_add(1)).map(|held| held.db.clone())",
        integration: &[],
        unit: &[ONE_HUB],
    },
    Mutation {
        name: "range-trust-not-carried",
        package: Package::Turboreld,
        breaks: "a range's clients of this machine are not trusted as the node's are",
        file: "turboreld/src/ranges.rs",
        original: "        if trusted && !given.iter().any(|m| m.mechanism() == Trust.mechanism()) {",
        replacement: "        if false && trusted && !given.iter().any(|m| m.mechanism() == Trust.mechanism()) {",
        integration: &[FOLLOWED],
        unit: &[],
    },
];
