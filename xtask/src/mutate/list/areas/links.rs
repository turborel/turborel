//! The mutations of a replica group's links and view changes asked first
//! (RULES.md R-TEST-9, D1620, D1621, D1622). A replica starts a view
//! change only once a quorum is willing, a primary a quorum answers is
//! not, and a member told of a later view joins it. Each end of a link
//! hears the other, drops it once silent, and the member that made it
//! makes it again, with TCP keepalive on. A link's steps and silence take
//! the time its round trips measure, and a link slow for the ticks is told,
//! shown and named in a primary's refusal (D4060, D4061).

use super::super::{Mutation, Package};

/// The test of a backup cut off alone, which must keep the group's view.
const ALONE: &str = "asking::a_backup_alone_not_hearing_its_primary_deposes_none";
/// The test of a member in an old view, which must learn the group's.
const LEARNS: &str = "asking::a_member_in_an_old_view_learns_the_view_from_another_member";
/// The test of a group whose round trips outlast its ticks, which must serve.
const SLOW_SERVES: &str = "slow_links::a_group_whose_round_trips_outlast_its_ticks_serves";
/// The test of a group too slow for its lease, whose refusal must name its links.
const SLOW_REFUSED: &str = "slow_links::a_refusal_of_a_group_too_slow_for_its_lease_names_its_links";

/// Each mechanism of the links and the asking taken away, which its tests
/// must then fail.
pub const LINKS: [Mutation; 15] = [
    Mutation {
        name: "view-change-unasked",
        package: Package::Replication,
        breaks: "a replica whose timer runs out starts a view change at once, so one alone deposes the primary",
        file: "replication/src/vr/normal.rs",
        original: "return self.ask_change(beat, out);",
        replacement: "return self.start_view_change(self.view.saturating_add(1), out);",
        integration: &[ALONE],
        unit: &[],
    },
    Mutation {
        name: "primary-willing-always",
        package: Package::Replication,
        breaks: "a primary a quorum answers is willing to give its view up",
        file: "replication/src/vr/asking.rs",
        original: "                entered || echoed",
        replacement: "                false",
        integration: &[ALONE],
        unit: &["vr::asking::tests::a_replica_is_willing_only_to_change_to_a_later_view_it_does_not_hold"],
    },
    Mutation {
        name: "view-change-short-of-quorum",
        package: Package::Replication,
        breaks: "a replica starts the view change it asked for with no other member willing",
        file: "replication/src/vr/asking.rs",
        original: "self.asking.willing.len().saturating_add(1) >= self.quorum()",
        replacement: "self.asking.willing.len().saturating_add(2) >= self.quorum()",
        integration: &[ALONE],
        unit: &["vr::asking::tests::a_view_change_starts_once_a_quorum_is_willing"],
    },
    Mutation {
        name: "later-view-not-learned",
        package: Package::Replication,
        breaks: "a member told by an answer that the group is in a later view stays in its own",
        file: "replication/src/vr/asking.rs",
        original: "        if m.normal && self.behind(m.current) {",
        replacement: "        if m.normal && self.behind(m.current) && m.willing {",
        integration: &[LEARNS],
        unit: &["vr::asking::tests::an_answer_normal_in_a_later_view_teaches_it"],
    },
    Mutation {
        name: "link-made-never-watched",
        package: Package::Server,
        breaks: "a link this member made is never found silent, so one to an address dropping every packet lasts for good",
        file: "server/src/replication/net/alive.rs",
        original: "        why = drain(&mut reading) => why,\n        why = only_if(beating, watch(&heard, beat)) => why,",
        replacement: "        why = drain(&mut reading) => why,",
        integration: &[],
        unit: &[
            "replication::net::alive::tests::a_link_made_beats_and_ends_once_silent",
            "replication::net::alive::tests::a_silent_link_is_made_again_at_the_address_its_name_gives_now",
        ],
    },
    Mutation {
        name: "link-taken-never-watched",
        package: Package::Server,
        breaks: "a link another member made is never found silent, so its reader waits for good",
        file: "server/src/replication/net/alive.rs",
        original: "&mut take) => why,\n        why = only_if(beating, watch(&heard, beat)) => why,",
        replacement: "&mut take) => why,",
        integration: &[],
        unit: &["replication::net::alive::tests::a_link_taken_beats_back_and_ends_once_silent"],
    },
    Mutation {
        name: "link-silence-off-the-clock",
        package: Package::Server,
        breaks: "a link's silence is read off the clock, so a member stalled longer than a few ticks drops every link as it resumes",
        file: "server/src/replication/net/alive.rs",
        original: "        silent = if now == seen { silent.saturating_add(1) } else { 0 };",
        replacement: "        silent = if now == seen { u64::try_from(now.elapsed().as_millis() / beat.tick.as_millis().max(1)).unwrap_or(u64::MAX) } else { 0 };",
        integration: &[],
        unit: &["replication::net::alive::tests::a_link_counts_its_own_stall_as_one_tick"],
    },
    Mutation {
        name: "link-idle-unbeaten",
        package: Package::Server,
        breaks: "a link this member made sends no heartbeat while it has no frame, so the other end drops it",
        file: "server/src/replication/net/alive.rs",
        original: "let frame = queue.next(tick).await.unwrap_or_default();",
        replacement: "let Some(frame) = queue.next(tick).await else { continue };",
        integration: &[],
        unit: &["replication::net::alive::tests::a_link_made_beats_and_ends_once_silent"],
    },
    Mutation {
        name: "link-dropped-for-good",
        package: Package::Server,
        breaks: "a link found silent is never made again, so a member restarted at a new address is never reached",
        file: "server/src/replication/net.rs",
        original: "                    tokio::time::sleep(self.tick).await;\n                    continue;",
        replacement: "                    return;",
        integration: &[],
        unit: &["replication::net::alive::tests::a_silent_link_is_made_again_at_the_address_its_name_gives_now"],
    },
    Mutation {
        name: "link-keepalive-off",
        package: Package::Server,
        breaks: "a link between members has no TCP keepalive, so a stopped member's links last until a write fails",
        file: "server/src/replication/net/sockets.rs",
        original: "    if times.apply(stream).is_err() {\n        drop(Keepalive::default().apply(stream));\n    }",
        replacement: "    drop(times);",
        integration: &[],
        unit: &[
            "replication::net::sockets::tests::a_link_has_tcp_keepalive_after_a_view_timeout_of_quiet",
            "replication::net::sockets::tests::both_ends_of_a_link_send_each_write_at_once",
        ],
    },
    Mutation {
        name: "link-first-address-alone",
        package: Package::Server,
        breaks: "a link tries only the first address its member's name gives, so a name whose first address never answers is never reached",
        file: "server/src/replication/net/sockets.rs",
        original: "        tries.spawn(TcpStream::connect(address));\n",
        replacement: "        tries.spawn(TcpStream::connect(address));\n        break;\n",
        integration: &[],
        unit: &["replication::net::sockets::tests::an_address_that_never_answers_does_not_keep_the_next_from_being_tried"],
    },
    Mutation {
        name: "link-step-fixed",
        package: Package::Server,
        breaks: "each step of making a link has three ticks however far its member is, so a group whose round trips outlast them never makes a link",
        file: "server/src/replication/net/paced.rs",
        original: "        doubled.min(view_timeout(tick)).max(floor)",
        replacement: "        floor.max(doubled.min(Duration::ZERO))",
        integration: &[SLOW_SERVES],
        unit: &[
            "replication::net::paced::tests::a_step_and_a_silence_follow_the_round_trip_measured",
            "replication::net::paced::tests::an_attempt_run_out_doubles_the_next",
        ],
    },
    Mutation {
        name: "link-slow-untold",
        package: Package::Server,
        breaks: "a link slow for the ticks is never told, so the operator learns nothing before writes stop",
        file: "server/src/replication/net/connecting.rs",
        original: "        let (Some(slow), Some((_, db))) = (slow, self.serving.get()) else { return };",
        replacement: "        let (Some(slow), Some((_, db))) = (slow.filter(|_| false), self.serving.get()) else { return };",
        integration: &[SLOW_SERVES, SLOW_REFUSED],
        unit: &[],
    },
    Mutation {
        name: "refusal-cause-unnamed",
        package: Package::Server,
        breaks: "a primary refusing a statement unconfirmed names no cause, though its links are slower than its ticks allow",
        file: "server/src/replication/net.rs",
        original: "    fn slow_links(&self) -> Option<String> {\n        self.slow_cause()",
        replacement: "    fn slow_links(&self) -> Option<String> {\n        self.slow_cause().filter(|_| false)",
        integration: &[SLOW_REFUSED],
        unit: &[],
    },
    Mutation {
        name: "round-trip-unshown",
        package: Package::Server,
        breaks: "REPLICAS shows no member's round trip",
        file: "server/src/replication/shown.rs",
        original: "link.pace.round_trip().filter(|_| !me)",
        replacement: "link.pace.round_trip().filter(|_| false)",
        integration: &[SLOW_SERVES],
        unit: &[],
    },
];
