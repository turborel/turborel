//! The mutations of a primary's view handed to a member, and of a new
//! member seeded from a backup and the archive (RULES.md R-TEST-9, D1490
//! to D1494). The primary waits until the member holds every record and
//! hands over only to one heard within a lease, takes no record meanwhile,
//! and a record refused is a connection lost. A seed stops at a gap, and a
//! replica recovering refuses another group's log and fetches the state
//! where it cannot check its own. A plug-in's unknown answer is a refusal,
//! and a hand-over's completion is told as its service ends after it, of
//! a statement that changed nothing. A seed past the primary's log is
//! refused.

use super::super::{Mutation, Package};

/// Each mechanism taken away, which its test must then fail.
pub const HAND_OVER: [Mutation; 11] = [
    Mutation {
        name: "hand-over-not-drained",
        package: Package::Replication,
        breaks: "a primary hands its view over before its member holds every record it appended (RULES.md D1490)",
        file: "replication/src/vr/hand_over.rs",
        original: "self.commit >= op && self.lead.acked.get(&member).is_some_and(|&acked| acked >= op)",
        replacement: "self.commit >= op",
        integration: &["hand_over::a_hand_over_waits_a_view_timeout_at_most"],
        unit: &[],
    },
    Mutation {
        name: "hand-over-to-the-unheard",
        package: Package::Replication,
        breaks: "a primary hands its view to a member not heard within a lease (RULES.md D1490)",
        file: "replication/src/vr/hand_over.rs",
        original: "        heard && acked >= self.commit",
        replacement: "        acked >= self.commit",
        integration: &["hand_over::a_hand_over_is_refused_to_a_member_not_caught_up"],
        unit: &[],
    },
    Mutation {
        name: "hand-over-takes-records",
        package: Package::Replication,
        breaks: "a primary handing its view over takes records still (RULES.md D1490)",
        file: "replication/src/vr/normal.rs",
        original: "        if self.lead.handing.is_some() {\n            return;",
        replacement: "        if self.lead.handing.is_some() && false {\n            return;",
        integration: &["hand_over::a_hand_over_waits_a_view_timeout_at_most"],
        unit: &[],
    },
    Mutation {
        name: "record-refused-as-misuse",
        package: Package::Replication,
        breaks: "a record a replica takes none for is refused as a misuse, which no client retries (RULES.md D1491)",
        file: "replication/src/driver/log.rs",
        original: "        if core.serving.is_none() || service.is_some_and(|s| s != core.services.last()) {\n            return Err(not_taken());",
        replacement: "        if core.serving.is_none() || service.is_some_and(|s| s != core.services.last()) {\n            return Err(misuse(\"the log's replica serves as no primary\"));",
        integration: &["driver::a_driver_carries_out_its_consensus"],
        unit: &[],
    },
    Mutation {
        name: "seed-through-a-gap",
        package: Package::Core,
        breaks: "a seed hands the journal the archive's records past a gap (RULES.md D1492)",
        file: "src/db/backup/seed.rs",
        original: "        if at != self.next {",
        replacement: "        if at < self.next {",
        integration: &["seeding::a_seed_stops_at_a_gap_and_is_refused_where_it_cannot_be_made"],
        unit: &[],
    },
    Mutation {
        name: "recovery-trusts-a-foreign-log",
        package: Package::Replication,
        breaks: "a replica recovering takes the primary's log though its database holds another group's records (RULES.md D1493)",
        file: "replication/src/vr/recovery.rs",
        original: "        if let Some(at) = self.disagreeing(&taken) {",
        replacement: "        if let Some(at) = self.disagreeing(&taken).filter(|_| false) {",
        integration: &["seeded::a_member_seeded_from_another_groups_backup_is_refused"],
        unit: &[],
    },
    Mutation {
        name: "recovery-trusts-an-unchecked-seed",
        package: Package::Replication,
        breaks: "a replica recovering whose last record the primary's log let go takes the log after it unchecked (RULES.md D1493)",
        file: "replication/src/vr/recovery.rs",
        original: "        let unchecked = held == taken.after && self.record(held).is_some();",
        replacement: "        let unchecked = false;",
        integration: &["seeded::a_seed_the_live_log_does_not_reach_fetches_the_state"],
        unit: &[],
    },
    Mutation {
        name: "plugin-unknown-answer-begins",
        package: Package::Replication,
        breaks: "a consensus plug-in's hand-over answer of an unknown byte begins a view change (RULES.md D1494)",
        file: "replication/src/plugin/convert.rs",
        original: "        _ => HandOver::NotServing,",
        replacement: "        _ => HandOver::Begun { view },",
        integration: &[],
        unit: &["plugin::convert::tests::an_unknown_hand_over_answer_is_a_refusal"],
    },
    Mutation {
        name: "hand-over-completion-told-of-any",
        package: Package::Server,
        breaks: "a completion told in place of a commit's failure of a statement that wrote a commit record (RULES.md D1491)",
        file: "server/src/native/requests/ended.rs",
        original: "    !open && !wrote && matches!(last, Reply::Complete(_))",
        replacement: "    !open && matches!(last, Reply::Complete(_))",
        integration: &[],
        unit: &["native::requests::ended::tests::a_completion_is_told_as_its_service_ends_after_it"],
    },
    Mutation {
        name: "hand-over-completion-told-in-a-transaction",
        package: Package::Server,
        breaks: "a completion told in place of a commit's failure of a transaction open (RULES.md D1491)",
        file: "server/src/native/requests/ended.rs",
        original: "    !open && !wrote && matches!(last, Reply::Complete(_))",
        replacement: "    !wrote && matches!(last, Reply::Complete(_))",
        integration: &[],
        unit: &["native::requests::ended::tests::a_completion_is_told_as_its_service_ends_after_it"],
    },
    Mutation {
        name: "seed-past-the-log-waits",
        package: Package::Replication,
        breaks: "a replica whose database holds records past the primary's log waits, refused by none (RULES.md D1493)",
        file: "replication/src/vr/recovery.rs",
        original: "            return self.foreign(taken.op.saturating_add(1), out);",
        replacement: "            return;",
        integration: &["seeded::a_member_seeded_past_the_primarys_log_is_refused"],
        unit: &[],
    },
];
