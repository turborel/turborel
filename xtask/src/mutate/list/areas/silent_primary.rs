//! The mutations of a primary falling silent once no quorum answers it,
//! of the STARTVIEWCHANGEs a view change waits on, and of a primary giving
//! its view up to a member in a later one (RULES.md R-TEST-9, D4182, D4183,
//! D4184). A primary no quorum echoed for two view timeouts of its
//! ticks taken in time sends no heartbeat and no PREPARE, a quorum's
//! echo starting the count again, and a replica sends its DOVIEWCHANGE
//! once f others started the view change. A primary asked for a view past
//! the next starts the change to the asker's. A quorum recovered from a
//! primary starts its count again, so one fallen silent beats again
//! (D4280).

use super::super::{Mutation, Package};

/// The test of a group of four whose primary reaches one member, which a
/// member reaching a quorum must replace.
const REPLACED: &str = "parted::a_member_reaching_a_quorum_replaces_a_primary_that_reaches_none";
/// The test of a primary of three that lost one link, which must keep its view.
const ANSWERED: &str = "parted::a_primary_a_quorum_answers_is_not_deposed";
/// The unit test of a primary falling silent at two view timeouts.
const SILENT: &str = "vr::lease::tests::a_primary_no_quorum_answers_falls_silent_at_two_view_timeouts";
/// The test of a member of three left in a later view, which must rejoin.
const REJOINS: &str = "parted::a_member_left_in_a_later_view_rejoins_the_group";
/// The unit test of a primary giving its view up to a member in a later one.
const GIVES_WAY: &str = "vr::asking::tests::a_primary_gives_its_view_up_to_a_member_in_a_later_view";
/// The unit test of late ticks and a quorum's echo keeping a primary beating.
const BEATING: &str = "vr::lease::tests::late_ticks_and_a_quorums_echo_keep_a_primary_beating";

/// The unit test of a quorum's recoveries waking a silent primary.
const RECOVERED: &str = "vr::lease::tests::a_silent_primary_beats_again_once_a_quorum_recovered_from_it";
/// The test of a group of one grown, its second member started late.
const GROWN: &str = "reconfigure::a_group_of_one_grown_keeps_its_primary_as_a_late_member_joins";

/// Each mechanism taken away, which its tests must then fail.
pub const SILENT_PRIMARY: [Mutation; 8] = [
    Mutation {
        name: "primary-never-silent",
        package: Package::Replication,
        breaks: "a primary no quorum answers beats on, so a backup that hears only it never joins a view change",
        file: "replication/src/vr/normal.rs",
        original: "if beat && !self.lapsed() {",
        replacement: "if beat {",
        integration: &[REPLACED],
        unit: &[SILENT],
    },
    Mutation {
        name: "silent-primary-prepares",
        package: Package::Replication,
        breaks: "a primary fallen silent sends a PREPARE, heard as a primary's",
        file: "replication/src/vr/normal.rs",
        original: "        if !self.lapsed() {\n            let prepare",
        replacement: "        if true {\n            let prepare",
        integration: &[],
        unit: &[SILENT],
    },
    Mutation {
        name: "silence-counts-late-ticks",
        package: Package::Replication,
        breaks: "a primary counts late ticks toward its silence, so a stall of its own silences it",
        file: "replication/src/vr/lease.rs",
        original: "count.ticks = count.ticks.saturating_add(u64::from(counted));",
        replacement: "count.ticks = count.ticks.saturating_add(1);",
        integration: &[],
        unit: &[BEATING],
    },
    Mutation {
        name: "echo-never-resets-silence",
        package: Package::Replication,
        breaks: "a quorum's echo never starts the count again, so every primary falls silent two view timeouts into its view",
        file: "replication/src/vr/lease.rs",
        original: "            *count = Unanswered { seen: confirmed, ..Unanswered::default() };",
        replacement: "            count.seen = confirmed;\n            count.ticks = count.ticks.saturating_add(u64::from(counted));",
        integration: &[ANSWERED],
        unit: &[BEATING],
    },
    Mutation {
        name: "start-view-change-waits-on-a-quorum",
        package: Package::Replication,
        breaks: "a replica of a group of four waits on two others' STARTVIEWCHANGE, so a member reaching one other never takes part",
        file: "replication/src/vr/view_change.rs",
        original: "let threshold = self.members.len().saturating_sub(self.quorum());",
        replacement: "let threshold = self.quorum().saturating_sub(1);",
        integration: &[REPLACED],
        unit: &[],
    },
    Mutation {
        name: "silent-at-one-view-timeout",
        package: Package::Replication,
        breaks: "a primary falls silent after one view timeout, before a link silent that long is made again",
        file: "replication/src/vr/lease.rs",
        original: "self.lead.unanswered.ticks >= self.options.view_timeout_ticks.saturating_mul(SILENT_VIEW_TIMEOUTS)",
        replacement: "self.lead.unanswered.ticks >= self.options.view_timeout_ticks",
        integration: &[],
        unit: &[SILENT],
    },
    Mutation {
        name: "primary-never-gives-way-to-a-later-asker",
        package: Package::Replication,
        breaks: "a member left in a later view asks forever, the primary of the earlier view never giving its view up",
        file: "replication/src/vr/asking.rs",
        original: "if later > self.view && self.status == Status::Normal && self.is_primary() {",
        replacement: "if false {",
        integration: &[REJOINS],
        unit: &[GIVES_WAY],
    },
    Mutation {
        name: "silent-primary-deaf-to-recovery",
        package: Package::Replication,
        breaks: "a primary counts no member that recovers from it, so a group grown from one moves its service to the member started late (RULES.md D4280)",
        file: "replication/src/vr/recovery.rs",
        original: "        self.answered_recovery(m.replica);",
        replacement: "",
        integration: &[GROWN],
        unit: &[RECOVERED],
    },
];
