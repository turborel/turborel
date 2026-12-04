//! Mutations of the cluster cover the relay's fence, by position and by
//! nonce, its refusal of a claim not committed, a sync of another
//! view refused as in doubt, a read giving a client's records as written, a
//! following database's kept checkpoints, and the steps of a transaction
//! over ranges, its reads past a later write, its prepares past a later
//! read, the deadline of a record left PENDING and each step's isolation,
//! and a whole number given a text setting on the command line (RULES.md
//! R-TEST-9, D3101, D3102, D3106, D3109, D3110).

use super::{Mutation, Package};

/// Each mechanism of the cluster broken alone, and the tests that fail.
pub const CLUSTER: [Mutation; 11] = [
    Mutation {
        name: "cluster-relay-fence",
        package: Package::Replication,
        breaks: "a writer of a claim no longer in force appends",
        file: "replication/src/service/relay.rs",
        original: "        if kept.current.0 != epoch || kept.current.1 != nonce {",
        replacement: "        if kept.current.1 != nonce {",
        integration: &["service::a_member_serves_the_writer_of_its_claim"],
        unit: &[],
    },
    Mutation {
        name: "cluster-sync-in-doubt",
        package: Package::Replication,
        breaks: "a primary answers a sync of a record another view appended",
        file: "replication/src/service/member.rs",
        original: "        if serving != view {",
        replacement: "        if false {",
        integration: &["service::a_member_serves_the_writer_of_its_claim", "service::the_log_service_stays_safe_under_faults"],
        unit: &[],
    },
    Mutation {
        name: "cluster-read-unwrapped",
        package: Package::Replication,
        breaks: "a read gives a client's records with the service's tag on them",
        file: "replication/src/service/member.rs",
        original: "                records.push((at, body.to_vec()));",
        replacement: "                records.push((at, record.clone()));",
        integration: &["service::a_member_serves_the_writer_of_its_claim", "service::the_log_service_stays_safe_under_faults"],
        unit: &[],
    },
    Mutation {
        name: "cluster-following-kept",
        package: Package::Server,
        breaks: "a following database on a store keeps no checkpoint, so a page node has none to pin",
        file: "src/db/checkpoint/following.rs",
        original: "        let start = st.record_kept(files, image)?;",
        replacement: "        let start = { drop((files, image)); through };",
        integration: &[],
        unit: &["cluster::tests::nodes::compute_nodes_write_ranges_kept_by_a_page_node"],
    },
    Mutation {
        name: "cluster-read-later-write",
        package: Package::Server,
        breaks: "a transaction over ranges reads a key written after its timestamp",
        file: "client/src/ranges/steps.rs",
        original: "            if written > at {",
        replacement: "            if false {",
        integration: &["ranges::transactions_over_ranges_are_serializable"],
        unit: &[],
    },
    Mutation {
        name: "cluster-prepare-later-read",
        package: Package::Server,
        breaks: "a transaction over ranges writes a key read after its timestamp, unpushed",
        file: "client/src/ranges/steps.rs",
        original: "                if rts > at {",
        replacement: "                if false {",
        integration: &["ranges::transactions_over_ranges_are_serializable", "ranges::concurrent_transfers_over_ranges_keep_the_total"],
        unit: &[],
    },
    Mutation {
        name: "cluster-pending-deadline",
        package: Package::Server,
        breaks: "a record left PENDING is never aborted, so a dead coordinator blocks its readers",
        file: "client/src/ranges/steps.rs",
        original: "                if deadline >= now {",
        replacement: "                if true {",
        integration: &["ranges::a_dead_coordinators_transaction_is_aborted_past_its_deadline"],
        unit: &[],
    },
    Mutation {
        name: "cluster-step-read-committed",
        package: Package::Server,
        breaks: "a step's read and write on a range are not one serializable act, so a write slips past a read",
        file: "client/src/ranges/steps.rs",
        original: "    run(c, \"SET TRANSACTION ISOLATION LEVEL SERIALIZABLE\")?;",
        replacement: "    run(c, \"SET TRANSACTION ISOLATION LEVEL READ COMMITTED\")?;",
        integration: &["ranges::concurrent_transfers_over_ranges_keep_the_total"],
        unit: &[],
    },
    Mutation {
        name: "cluster-claim-nonce",
        package: Package::Replication,
        breaks: "a writer whose claim's position another writer's claim took appends under it",
        file: "replication/src/service/relay.rs",
        original: "        if kept.current.0 != epoch || kept.current.1 != nonce {",
        replacement: "        if kept.current.0 != epoch {",
        integration: &[],
        unit: &["service::relay::tests::only_the_writer_of_the_claim_in_force_appends"],
    },
    Mutation {
        name: "cluster-claim-unsettled",
        package: Package::Replication,
        breaks: "the service takes appends under a claim not committed, which a later view may replace",
        file: "replication/src/service/relay.rs",
        original: "        if committed < Lsn(epoch) {",
        replacement: "        if false {",
        integration: &["service::the_log_service_stays_safe_under_faults"],
        unit: &["service::relay::tests::only_the_writer_of_the_claim_in_force_appends"],
    },
    Mutation {
        name: "settings-digits-as-text",
        package: Package::Turboreld,
        breaks: "a whole number given a text setting on the command line is refused, as CLUSTER.RANGES=1 was",
        file: "turboreld/src/config_file.rs",
        original: "            if !matches!(self.value, Value::Exact(_)) {",
        replacement: "            if true {",
        integration: &["cluster::a_cluster_of_processes_stays_serializable_through_kills"],
        unit: &["config_file::tests::a_whole_number_given_a_text_setting_is_its_digits"],
    },
];
