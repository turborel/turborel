//! The mutations of a primary falling silent once no quorum answers it,
//! and of the STARTVIEWCHANGEs a view change waits on (RULES.md R-TEST-9,
//! D4182, D4183). A primary no quorum echoed for two view timeouts of its
//! ticks taken in time sends no heartbeat and no PREPARE, a quorum's
//! echo starting the count again, and a replica sends its DOVIEWCHANGE
//! once f others started the view change.

use super::super::{Mutation, Package};

/// The test of a group of four whose primary reaches one member, which a
/// member reaching a quorum must replace.
const REPLACED: &str = "parted::a_member_reaching_a_quorum_replaces_a_primary_that_reaches_none";
/// The test of a primary of three that lost one link, which must keep its view.
const ANSWERED: &str = "parted::a_primary_a_quorum_answers_is_not_deposed";
/// The unit test of a primary falling silent at two view timeouts.
const SILENT: &str = "vr::lease::tests::a_primary_no_quorum_answers_falls_silent_at_two_view_timeouts";
/// The unit test of late ticks and a quorum's echo keeping a primary beating.
const BEATING: &str = "vr::lease::tests::late_ticks_and_a_quorums_echo_keep_a_primary_beating";

/// Each mechanism taken away, which its tests must then fail.
pub const SILENT_PRIMARY: [Mutation; 6] = [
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
        original: "(seen, ticks.saturating_add(u64::from(counted)))",
        replacement: "(seen, ticks.saturating_add(1))",
        integration: &[],
        unit: &[BEATING],
    },
    Mutation {
        name: "echo-never-resets-silence",
        package: Package::Replication,
        breaks: "a quorum's echo never starts the count again, so every primary falls silent two view timeouts into its view",
        file: "replication/src/vr/lease.rs",
        original: "} else { (confirmed, 0) };",
        replacement: "} else { (confirmed, ticks.saturating_add(u64::from(counted))) };",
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
        original: "self.lead.unanswered.1 >= self.options.view_timeout_ticks.saturating_mul(SILENT_VIEW_TIMEOUTS)",
        replacement: "self.lead.unanswered.1 >= self.options.view_timeout_ticks",
        integration: &[],
        unit: &[SILENT],
    },
];
