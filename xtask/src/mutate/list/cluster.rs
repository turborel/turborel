//! Mutations of the cluster cover the relay's fence, a sync of another
//! view refused as in doubt, a read giving a client's records as written, a
//! following database's kept checkpoints, and the steps of a transaction
//! over ranges, its reads past a later write, its prepares past a later
//! read, the deadline of a record left PENDING and each step's isolation,
//! and a promoted relay's claim (RULES.md R-TEST-9, D3101, D3102, D3106,
//! D3109).

use super::{Mutation, Package};

/// Each mechanism of the cluster broken alone, and the tests that fail.
pub const CLUSTER: [Mutation; 9] = [
    Mutation {
        name: "cluster-relay-fence",
        package: Package::Replication,
        breaks: "a writer of a claim no longer in force appends",
        file: "replication/src/service/relay.rs",
        original: "        if kept.current.0 != epoch {\n            return Ok(Taken::Fenced(kept.current.0));",
        replacement: "        if false {\n            return Ok(Taken::Fenced(kept.current.0));",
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
        name: "cluster-relay-promote-stale",
        package: Package::Replication,
        breaks: "a member promoted keeps a claim a later view replaced, so a fenced writer appends again",
        file: "replication/src/service/relay.rs",
        original: "        kept.current = Relay::scan(&*log, from)?.unwrap_or(given);",
        replacement: "        kept.current = Relay::scan(&*log, from)?.unwrap_or(kept.current.clone());",
        integration: &["service::the_log_service_stays_safe_under_faults"],
        unit: &[],
    },
];
