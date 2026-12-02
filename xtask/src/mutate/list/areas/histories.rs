//! Mutations of the histories' checker and of the simulator of many
//! groups (RULES.md R-TEST-9, D1880 to D1889). Each breaks what the
//! checker or the simulator relies on, so the tests that plant an anomaly
//! or replay a seed fail.

use super::super::{Mutation, Package};

/// The graph's edges, the levels, the reads' checks and the toy store's
/// validation, each broken.
pub const HISTORIES: [Mutation; 7] = [
    Mutation {
        name: "history-no-read-write-edges",
        package: Package::Core,
        breaks: "the graph has no read-write edges, so no G-single or G2 is found",
        file: "support/src/history/graph.rs",
        original: "arcs.push(Arc { from: reader, to, kind: Kind::ReadWrite, key, before: read, after: Some(later), level: txn.level });",
        replacement: "let _ = to;",
        integration: &[
            "isolation_anomalies::histories::planted::read_skew_is_found_in_registers",
            "isolation_anomalies::histories::planted::write_skew_is_found_in_lists",
        ],
        unit: &[],
    },
    Mutation {
        name: "history-no-write-read-edges",
        package: Package::Core,
        breaks: "the graph has no write-read edges, so no G1c is found",
        file: "support/src/history/graph.rs",
        original: "arcs.push(Arc { from, to: reader, kind: Kind::WriteRead, key, before: read, after: read, level: txn.level });",
        replacement: "let _ = from;",
        integration: &[
            "isolation_anomalies::histories::planted::circular_information_flow_is_found_in_lists",
            "isolation_anomalies::histories::planted::read_skew_is_found_in_a_bank",
        ],
        unit: &[],
    },
    Mutation {
        name: "history-no-write-write-edges",
        package: Package::Core,
        breaks: "the graph has no write-write edges, so no G0 is found",
        file: "support/src/history/graph.rs",
        original: "arcs.push(Arc { from, to, kind: Kind::WriteWrite, key, before, after: Some(after), level });",
        replacement: "let _ = (from, to, level);",
        integration: &[
            "isolation_anomalies::histories::planted::dirty_writes_are_found_in_lists",
            "isolation_anomalies::histories::planted::dirty_writes_are_found_in_registers",
        ],
        unit: &[],
    },
    Mutation {
        name: "history-g2-at-repeatable-read",
        package: Package::Core,
        breaks: "REPEATABLE READ is held to exclude G2, which the standard's P2 does not",
        file: "support/src/history/levels.rs",
        original: "Class::G2 => level >= Level::Serializable,",
        replacement: "Class::G2 => level >= Level::RepeatableRead,",
        integration: &["isolation_anomalies::histories::planted::each_anomaly_is_forbidden_only_where_its_level_excludes_it"],
        unit: &[],
    },
    Mutation {
        name: "history-aborted-reads-unseen",
        package: Package::Core,
        breaks: "a read of an aborted transaction's write is not found",
        file: "support/src/history/orders.rs",
        original: "if w.txn != place && history.txns[w.txn].outcome == Outcome::Aborted {",
        replacement: "if false {",
        integration: &[
            "isolation_anomalies::histories::planted::aborted_reads_are_found_in_lists",
            "isolation_anomalies::histories::planted::aborted_reads_are_found_in_registers",
        ],
        unit: &[],
    },
    Mutation {
        name: "history-list-orders-unchecked",
        package: Package::Core,
        breaks: "two list reads neither a prefix of the other pass",
        file: "support/src/history/orders.rs",
        original: "if !order.starts_with(&kept) && !refused.contains(&key) {",
        replacement: "if false && !refused.contains(&key) {",
        integration: &["isolation_anomalies::histories::correct::malformed_histories_are_refused"],
        unit: &[],
    },
    Mutation {
        name: "history-toy-unvalidated",
        package: Package::Core,
        breaks: "the toy store's SERIALIZABLE checks no reads at commit, so correct runs show write skew",
        file: "support/src/history/toy.rs",
        original: "let validates = open.level == Level::Serializable && self.flaw != Flaw::NoValidation;",
        replacement: "let validates = false;",
        integration: &["isolation_anomalies::histories::correct::correct_histories_pass_at_every_level"],
        unit: &[],
    },
];

/// The simulator of many groups' seed, nodes, clocks and transfers, each
/// broken.
pub const CLUSTER: [Mutation; 4] = [
    Mutation {
        name: "cluster-seed-source-skipped",
        package: Package::Replication,
        breaks: "the faults' generator is seeded by the wall clock, not split from the run's seed",
        file: "support/src/replication/sim/cluster.rs",
        original: "let (faults, others) = (rng.split(5), rng.split(6));",
        replacement: "let (faults, others) = (Rng::new(u64::from(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().subsec_nanos())), rng.split(6));",
        integration: &["cluster::a_seed_makes_its_cluster_run_again"],
        unit: &[],
    },
    Mutation {
        name: "cluster-kill-spares-replicas",
        package: Package::Replication,
        breaks: "a node killed crashes none of the replicas it hosts",
        file: "support/src/replication/sim/cluster.rs",
        original: "groups[group].runner.crash_for(replica, down)?;",
        replacement: "let _ = (group, replica);",
        integration: &["cluster::many_groups_on_many_nodes_stay_safe_and_converge"],
        unit: &[],
    },
    Mutation {
        name: "cluster-transfer-goes-back",
        package: Package::Replication,
        breaks: "a node keeps any page image sent, so a late one takes its page back",
        file: "support/src/replication/sim/cluster/transfers.rs",
        original: "if held.is_none_or(|(had, _)| at > had) {",
        replacement: "if held.is_none_or(|(had, _)| at != had) {",
        integration: &["cluster::pages_are_served_true_through_lost_shards_and_a_dying_store"],
        unit: &[],
    },
    Mutation {
        name: "cluster-clock-judged-without-delay",
        package: Package::Replication,
        breaks: "a reading's age is not allowed for, so nodes are judged past the offset that are not",
        file: "support/src/replication/sim/cluster/clock.rs",
        original: "let far = least > self.max_offset || most < -self.max_offset;",
        replacement: "let far = lag.abs() > self.max_offset - 2;",
        integration: &["cluster::many_groups_on_many_nodes_stay_safe_and_converge"],
        unit: &[],
    },
];
