//! The mutations of the links' capabilities and groups (RULES.md R-TEST-9,
//! D1680 to D1683). A link speaks only what both its ends offer, withholds
//! a frame that needs what it lacks, keeps a link without heartbeats
//! through silence, and refuses a member of another group. The consensus
//! is told what each link speaks, and asks no member without asked view
//! changes, counting it willing, and never counts a silent member so. A
//! member of a build before offers is spoken to without them. A link's
//! queue and the inbox replace an older frame of a kind by the newer, a
//! link's queue holds what may not be replaced within its bound, and a
//! message past a frame crosses in pieces (RULES.md D3303 to D3305).

use super::super::{Mutation, Package};

/// The registry's file.
const REGISTRY: &str = "replication/src/capabilities.rs";
/// The hello's file.
const HELLO: &str = "server/src/replication/net/hello.rs";
/// The links' file of heartbeats and silence.
const ALIVE: &str = "server/src/replication/net/alive.rs";
/// The asking's file.
const ASKING: &str = "replication/src/vr/asking.rs";
/// The simulation of groups of mixed builds.
const MIXED: &str = "simulation::groups_of_mixed_builds_stay_safe_and_change_views";
/// The unit test of tags 13 and 14 withheld on a link.
const WITHHELD: &str = "replication::net::alive::tests::a_link_withholds_tags_13_and_14_from_a_member_without_them";
/// The unit test of a link without heartbeats.
const UNBEATEN: &str = "replication::net::alive::tests::a_link_without_heartbeats_beats_none_and_is_never_dropped_for_silence";
/// The unit test of a transport speaking to an older member.
const OLDER: &str = "replication::net::alive::tests::a_transport_speaks_to_an_older_member_without_what_it_lacks";
/// The unit test of a transport speaking to a member that never answers.
const ELDER: &str = "replication::net::alive::tests::a_transport_speaks_nothing_to_a_member_that_never_answers_its_offer";
/// The unit test of a hello of a build before offers.
const ELDER_HELLO: &str = "replication::net::hello::tests::a_hello_of_a_build_before_offers_speaks_nothing";
/// The unit test of an unanswered offer, by whether its member is noted
/// older.
const NOTED: &str = "replication::net::alive::tests::an_offer_unanswered_speaks_nothing_only_to_a_member_noted_older";
/// The simulation of a lone deaf member.
const DEAF: &str = "simulation::a_group_of_one_build_refuses_a_lone_deaf_members_change";
/// The unit test of the asking without a member's capability.
const UNASKED: &str = "vr::asking::tests::a_member_without_asked_changes_is_never_asked_and_counts_as_willing_while_heard";

/// Each rule of the capabilities and groups taken away, which its tests
/// must then fail.
pub const CAPABILITIES: [Mutation; 25] = [
    Mutation {
        name: "capability-never-needed",
        package: Package::Replication,
        breaks: "a link carries every frame, so a member is sent tags its build refuses",
        file: REGISTRY,
        original: "        needed(table, frame).is_none_or(|c| self.has(c))",
        replacement: "        needed(table, frame).is_none_or(|_| true)",
        integration: &[],
        unit: &[
            "capabilities::tests::a_link_carries_a_gated_frame_only_if_it_speaks_its_capability",
            "capabilities::tests::a_parts_link_carries_a_gated_kind_only_if_it_speaks_it",
        ],
    },
    Mutation {
        name: "capabilities-of-either",
        package: Package::Replication,
        breaks: "a link speaks what either end offers, so an older member is sent what it lacks",
        file: REGISTRY,
        original: "        Capabilities(self.0 & other.0)",
        replacement: "        Capabilities(self.0 | other.0)",
        integration: &[],
        unit: &["capabilities::tests::the_set_both_have_is_what_each_offers"],
    },
    Mutation {
        name: "ask-change-ungated",
        package: Package::Replication,
        breaks: "ASKCHANGE needs no capability, so a member without asked view changes is sent tag 13",
        file: REGISTRY,
        original: "    gated(tags::ASK_CHANGE, \"ASKCHANGE\", ASKED_CHANGES),",
        replacement: "    base(tags::ASK_CHANGE, \"ASKCHANGE\"),",
        integration: &[],
        unit: &["capabilities::tests::tags_13_and_14_need_asked_view_changes"],
    },
    Mutation {
        name: "heartbeat-ungated",
        package: Package::Replication,
        breaks: "an empty frame needs no capability, so a member without heartbeats is sent them",
        file: REGISTRY,
        original: "        None => Some(HEARTBEATS),",
        replacement: "        None => None,",
        integration: &[],
        unit: &[
            "capabilities::tests::tags_13_and_14_need_asked_view_changes",
            "capabilities::tests::a_link_carries_a_gated_frame_only_if_it_speaks_its_capability",
        ],
    },
    Mutation {
        name: "link-made-sends-all",
        package: Package::Server,
        breaks: "a link this member made sends every frame queued, tags 13 and 14 to a member without them",
        file: ALIVE,
        original: "if !spoken.carries(&frame) || (!pieces && frame.len() > MAX_FRAME) {",
        replacement: "if !pieces && frame.len() > MAX_FRAME {",
        integration: &[],
        unit: &[WITHHELD, UNBEATEN, OLDER],
    },
    Mutation {
        name: "silence-watched-without-heartbeats",
        package: Package::Server,
        breaks: "a link without heartbeats is dropped for silence, so a member without them is cut off while idle",
        file: ALIVE,
        original: "    let beating = spoken.has(HEARTBEATS);\n    tokio::select! {\n        biased;\n        why = drain(&mut reading) => why,",
        replacement: "    let beating = true;\n    tokio::select! {\n        biased;\n        why = drain(&mut reading) => why,",
        integration: &[],
        unit: &[UNBEATEN],
    },
    Mutation {
        name: "group-unchecked",
        package: Package::Server,
        breaks: "a member of another group is linked as one of this group",
        file: HELLO,
        original: "        if other.group != self.group {",
        replacement: "        if other.group == u64::MAX {",
        integration: &[],
        unit: &[
            "replication::net::hello::tests::a_member_of_another_group_is_refused_at_both_ends",
            "replication::net::alive::tests::a_transport_refuses_a_member_of_another_group",
        ],
    },
    Mutation {
        name: "answer-not-agreed",
        package: Package::Server,
        breaks: "the member that made a link speaks all it offers, whatever the other answered",
        file: HELLO,
        original: "        Ok(Ok(frame)) => Offer::read(&frame),",
        replacement: "        Ok(Ok(_)) => Some(ours),",
        integration: &[],
        unit: &["replication::net::hello::tests::members_of_two_builds_agree_on_what_both_have", OLDER],
    },
    Mutation {
        name: "spoken-forgotten",
        package: Package::Server,
        breaks: "the transport never tells what a member's link speaks, so the consensus asks it what it cannot answer",
        file: "server/src/replication/net.rs",
        original: "self.spoken.lock().unwrap_or_else(PoisonError::into_inner).insert(member, spoken);",
        replacement: "drop(spoken);",
        integration: &[],
        unit: &[OLDER],
    },
    Mutation {
        name: "spoken-never-told",
        package: Package::Replication,
        breaks: "the driver never tells the consensus what the links speak, so VR asks members that cannot answer",
        file: "replication/src/driver/spoken.rs",
        original: "            if self.spoken.news(member, capabilities) {",
        replacement: "            if self.spoken.news(member, capabilities) && member.0 == 0 {",
        integration: &[MIXED],
        unit: &[],
    },
    Mutation {
        name: "unasked-asked",
        package: Package::Replication,
        breaks: "VR sends ASKCHANGE to a member without asked view changes",
        file: ASKING,
        original: ".partition(|m| !self.asking.unasked.contains(m));",
        replacement: ".partition(|_| true);",
        integration: &[MIXED],
        unit: &[UNASKED],
    },
    Mutation {
        name: "unasked-not-counted",
        package: Package::Replication,
        breaks: "a member without asked view changes is not counted willing, so the asking waits for an answer that never comes",
        file: ASKING,
        original: "            (self.asking.view, self.asking.willing) = (view, lately);",
        replacement: "            (self.asking.view, self.asking.willing) = (view, BTreeSet::new());\n            drop(lately);",
        integration: &[],
        unit: &[UNASKED],
    },
    Mutation {
        name: "elder-answered",
        package: Package::Server,
        breaks: "a member of a build before offers is sent an answer it reads as a frame of its link",
        file: HELLO,
        original: "    if theirs.is_some() {",
        replacement: "    if theirs.is_some() || theirs.is_none() {",
        integration: &[],
        unit: &[ELDER_HELLO, "replication::net::alive::tests::a_transport_takes_the_first_frame_of_a_member_that_makes_no_offer"],
    },
    Mutation {
        name: "elder-first-frame-dropped",
        package: Package::Server,
        breaks: "the first frame of a member of a build before offers is lost, read as no offer",
        file: "server/src/replication/net.rs",
        original: "        if let Some(frame) = first {\n            take(frame);\n        }",
        replacement: "        drop(first);",
        integration: &[],
        unit: &["replication::net::alive::tests::a_transport_takes_the_first_frame_of_a_member_that_makes_no_offer"],
    },
    Mutation {
        name: "unanswered-given-up",
        package: Package::Server,
        breaks: "an offer unanswered is taken for a member of a build before offers, so a member not yet listening is spoken nothing for good",
        file: HELLO,
        original: "        Err(_) => None,",
        replacement: "        Err(_) => Some(Offer::ELDER),",
        integration: &[],
        unit: &["replication::net::hello::tests::an_offer_unanswered_speaks_nothing", NOTED],
    },
    Mutation {
        name: "part-offered-to-elder",
        package: Package::Server,
        breaks: "a part is asked of a member of a build before offers with an offer, which it refuses as a part's message",
        file: "server/src/replication/net.rs",
        original: "        let offering = self.capabilities(member).is_some_and(|c| c.has(OFFERS));",
        replacement: "        let offering = self.capabilities(member).is_some_and(|_| true);",
        integration: &[],
        unit: &["replication::net::alive::tests::a_part_is_asked_of_a_member_that_makes_no_offer_without_one"],
    },
    Mutation {
        name: "silence-counted-willing",
        package: Package::Replication,
        breaks: "every member, silent or not, is counted willing, so a lone deaf member deposes a healthy primary",
        file: ASKING,
        original: ".partition(|m| !self.asking.unasked.contains(m));",
        replacement: ".partition(|_| false);",
        integration: &[DEAF],
        unit: &[],
    },
    Mutation {
        name: "silence-taken-elder",
        package: Package::Server,
        breaks: "every member that leaves an offer unanswered is spoken nothing, a link never made again",
        file: "server/src/replication/net/connecting.rs",
        original: "        let elder = self.linked.lock().unwrap_or_else(PoisonError::into_inner).elders.contains(&member);",
        replacement: "        let elder = true;",
        integration: &[],
        unit: &[NOTED],
    },
    Mutation {
        name: "elder-never-noted",
        package: Package::Server,
        breaks: "a member whose connection made no offer is never noted older, so a link to it is never made",
        file: "server/src/replication/net/linked.rs",
        original: "            self.elders.insert(member);",
        replacement: "            drop(member);",
        integration: &[],
        unit: &[NOTED, ELDER, "replication::net::alive::tests::a_transport_takes_the_first_frame_of_a_member_that_makes_no_offer"],
    },
    Mutation {
        name: "unasked-silent-counted",
        package: Package::Replication,
        breaks: "a member of an older build is counted willing though silent, so a lone replica cut off reaches a quorum by it",
        file: ASKING,
        original: "        self.heard.get(&member).is_some_and(|&at| now.saturating_sub(at) < within)",
        replacement: "        self.heard.get(&member).is_none_or(|_| now >= within || now < within)",
        integration: &[],
        unit: &[UNASKED],
    },
    Mutation {
        name: "none-to-ask-waits",
        package: Package::Replication,
        breaks: "a replica none of whose others speaks asked view changes waits to hear them, so a group of older builds never changes views",
        file: ASKING,
        original: "asked.is_empty());",
        replacement: "asked.is_empty() && asked.len() > 1);",
        integration: &[MIXED],
        unit: &[UNASKED],
    },
    Mutation {
        name: "link-frame-never-replaced",
        package: Package::Server,
        breaks: "a link's queue keeps every DOVIEWCHANGE resent, each holding a window, as a view change waits",
        file: "server/src/replication/net/queue.rs",
        original: ".partition(|f| f.first() == Some(&tag));",
        replacement: ".partition(|f| f.first() == Some(&tag) && f.is_empty());",
        integration: &[],
        unit: &["replication::net::queue::tests::a_newer_frame_of_a_kind_replaces_the_older_at_the_end"],
    },
    Mutation {
        name: "link-queue-held-cost-ignored",
        package: Package::Server,
        breaks: "a link's queue counts a small frame's bytes alone, so the bound holds many times its bytes of them",
        file: "server/src/replication/net/queue.rs",
        original: "let after = waiting.kept.saturating_add(frame.len()).saturating_add(HELD);",
        replacement: "let after = waiting.kept.saturating_add(frame.len());",
        integration: &[],
        unit: &["replication::net::queue::tests::a_small_frame_counts_what_holding_it_costs"],
    },
    Mutation {
        name: "pieces-never-joined",
        package: Package::Server,
        breaks: "a reader takes each piece of a message as a message, so one past MAX_FRAME never arrives whole",
        file: "server/src/replication/net/frames.rs",
        original: "    let more = word & MORE != 0;",
        replacement: "    let more = word & MORE != 0 && word == 0;",
        integration: &[],
        unit: &[
            "replication::net::frames::tests::a_message_past_max_frame_crosses_whole_in_pieces",
            "replication::net::frames::tests::a_heartbeat_between_pieces_is_heard",
        ],
    },
    Mutation {
        name: "inbox-never-replaces",
        package: Package::Replication,
        breaks: "an inbox past its bound keeps every frame of a kind a newer one makes useless",
        file: "replication/src/driver/seams/inbox.rs",
        original: "        if arrivals.bytes.saturating_add(frame.len()) > arrivals.bound() {",
        replacement: "        if arrivals.bytes.saturating_add(frame.len()) > arrivals.bound().saturating_mul(usize::MAX) {",
        integration: &[],
        unit: &["driver::seams::inbox::tests::past_its_bound_a_newer_frame_replaces_the_older_of_its_kind"],
    },
];
