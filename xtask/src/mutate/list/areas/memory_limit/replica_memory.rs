//! The mutations of a replica's log held to its memory budget (R-TEST-9,
//! RULES.md D3300 to D3309). Of the count, the reservation never made and
//! never resized. Of the share, a checkpoint never due for the records a
//! log holds, a follower counting them to the log's end past what it
//! replayed, a log that says it holds none, and retention past its share.
//! Of the view change, a DOVIEWCHANGE encoded again at each heartbeat, and
//! the logs below the best kept by the next primary. Of the links, every
//! drop told, not once a minute, and a part's link holding pieces past
//! its share.

use super::super::super::{Mutation, Package};

/// The driver's memory.
const MEMORY: &str = "replication/src/driver/memory.rs";
/// The view change.
const CHANGE: &str = "replication/src/vr/view_change.rs";
/// The server's test of members restarted under writes.
const RESTARTED: &str = "recovered_memory::a_member_restarted_under_writes_stays_within_its_budget";

/// The mutations of a replica's log held to its memory budget.
pub const REPLICA_MEMORY: [Mutation; 12] = [
    Mutation {
        name: "replica-log-uncounted",
        package: Package::Server,
        breaks: "a replica's log is never reserved, and MEMORY_RESERVATIONS shows nothing of it",
        file: "server/src/replication.rs",
        original: "        driver.count_in(&budget)?;\n",
        replacement: "",
        integration: &[RESTARTED],
        unit: &[],
    },
    Mutation {
        name: "replica-log-unresized",
        package: Package::Server,
        breaks: "a replica's reservation stays empty whatever its log holds",
        file: MEMORY,
        original: "counted.held.resize_anyway(bytes);",
        replacement: "counted.held.resize_anyway(0);",
        integration: &[RESTARTED],
        unit: &[],
    },
    Mutation {
        name: "held-log-checkpoint-ignored",
        package: Package::Server,
        breaks: "a checkpoint comes due only by its settings, the records a replica holds past its share",
        file: "src/db/checkpoint/due.rs",
        original: "log.holds_records() && logged >= held_share(&current).max(1)",
        replacement: "false && logged >= held_share(&current).max(1)",
        integration: &[RESTARTED],
        unit: &[],
    },
    Mutation {
        name: "follower-counts-to-log-end",
        package: Package::Server,
        breaks: "a follower counts the log to its end, so a member behind takes a checkpoint after each replay",
        file: "src/db/checkpoint/due.rs",
        original: "Some(crate::txn::Held::Following) => Lsn(lock_builtin(&st.tx.following).replayed.0.saturating_add(1)),",
        replacement: "Some(crate::txn::Held::Following) => log.end(),",
        integration: &[RESTARTED],
        unit: &[],
    },
    Mutation {
        name: "replica-log-holds-none",
        package: Package::Server,
        breaks: "a replica's log says it holds no records, so its share never asks a checkpoint",
        file: "replication/src/driver/log.rs",
        original: "    fn holds_records(&self) -> bool {\n        true\n    }",
        replacement: "    fn holds_records(&self) -> bool {\n        false\n    }",
        integration: &[RESTARTED],
        unit: &[],
    },
    Mutation {
        name: "retention-past-share",
        package: Package::Server,
        breaks: "retention keeps REPLICATION.RETAIN_BYTES before the checkpoint, past its share of the budget",
        file: MEMORY,
        original: "self.retain_bytes.min(share(&counted.budget))",
        replacement: "self.retain_bytes.max(share(&counted.budget))",
        integration: &[RESTARTED],
        unit: &[],
    },
    Mutation {
        name: "doviewchange-encoded-again",
        package: Package::Replication,
        breaks: "a DOVIEWCHANGE sent again is encoded again, another copy of the window each heartbeat",
        file: CHANGE,
        original: "            Some(frame) => frame,",
        replacement: "            Some(_) => self.encode_done(),",
        integration: &["view_change_memory::a_doviewchange_sent_again_is_the_same_bytes"],
        unit: &[],
    },
    Mutation {
        name: "candidate-logs-kept",
        package: Package::Replication,
        breaks: "the next primary keeps every log it gathers, not only the best",
        file: CHANGE,
        original: "            held.log = Vec::new();\n",
        replacement: "",
        integration: &["view_change_memory::the_next_primary_holds_only_the_best_log"],
        unit: &[],
    },
    Mutation {
        name: "sends-dropped-told-each",
        package: Package::Server,
        breaks: "a link past its bound tells every frame it drops, an event for each on a slow link",
        file: "server/src/replication/net/queue.rs",
        original: "if self.told.is_some_and(|at| now.saturating_duration_since(at) < TOLD_EVERY) {",
        replacement: "if false && self.told.is_some_and(|at| now.saturating_duration_since(at) < TOLD_EVERY) {",
        integration: &[],
        unit: &["replication::net::queue::tests::a_frame_past_the_bound_is_dropped_and_the_first_drop_told"],
    },
    Mutation {
        name: "part-pieces-unbounded",
        package: Package::Server,
        breaks: "a part's link holds pieces of a message past REPLICATION.LINK_BYTES",
        file: "server/src/replication/parts.rs",
        original: "let mut pieces = Pieces::within(&held.pieces, held.most());",
        replacement: "let mut pieces = Pieces::new(&held.pieces);",
        integration: &[],
        unit: &["replication::parts::tests::a_part_links_pieces_are_counted_and_bounded_by_the_link_bytes"],
    },
    Mutation {
        name: "link-bytes-ignored",
        package: Package::Server,
        breaks: "a link's queue holds the derived default whatever REPLICATION.LINK_BYTES says",
        file: "server/src/replication/net/queue.rs",
        original: "        match self.per_link.load(Ordering::Acquire) {",
        replacement: "        match 0 {",
        integration: &[],
        unit: &["replication::net::queue::tests::each_link_holds_what_it_drains_between_heartbeats"],
    },
    Mutation {
        name: "link-bytes-heartbeat-ignored",
        package: Package::Server,
        breaks: "the default link bytes ignore the heartbeat's ticks, a link holding what it drains in one tick",
        file: "server/src/replication/net/queue.rs",
        original: ".saturating_mul(turborel_replication::vr::HEARTBEAT_TICKS);",
        replacement: ";",
        integration: &[],
        unit: &["replication::net::queue::tests::each_link_holds_what_it_drains_between_heartbeats"],
    },
];
