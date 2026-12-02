//! The mutations of a replica group slowed (RULES.md R-TEST-9, D1623,
//! D1624). A backup counts its primary's silence in the ticks it took in
//! time, the ticks a driver takes at once are late but the last, and a
//! statement whose lease lapsed waits for it, in its own ticks.

use super::super::{Mutation, Package};

/// The test of a backup's late ticks, which are no silence.
const LATE: &str = "stalls::a_backup_counts_no_silence_in_the_ticks_it_took_late";
/// The test of a backup paused, which keeps its view.
const PAUSED: &str = "liveness::a_replica_paused_while_its_primary_is_heard_keeps_its_view";
/// The sweep of groups stalled whole.
const STALLED: &str = "simulation::groups_stalled_whole_keep_their_view";
/// The test of a statement waiting for its lease.
const WAITS: &str = "stalls::a_statement_waits_a_while_for_its_lease_confirmed_again";
/// The test of a group frozen by turns.
const FROZEN: &str = "starved::a_group_frozen_by_turns_keeps_its_view_and_serves";

/// Each mechanism of a slowed group taken away, which its tests must then
/// fail.
pub const STALLS: [Mutation; 5] = [
    Mutation {
        name: "late-tick-counted",
        package: Package::Replication,
        breaks: "a backup counts the ticks it took late as silence, so a stall past a view timeout gives a healthy primary up",
        file: "replication/src/vr/normal.rs",
        original: "self.timers.heard.saturating_add(u64::from(counted))",
        replacement: "self.timers.heard.saturating_add(1)",
        integration: &[LATE, PAUSED, STALLED],
        unit: &[],
    },
    Mutation {
        name: "ticks-never-late",
        package: Package::Replication,
        breaks: "a driver steps every tick it took at once as one in time",
        file: "replication/src/driver/effects.rs",
        original: "self.step(if k < ticks { Input::LateTick } else { Input::Tick })?;",
        replacement: "self.step(Input::Tick)?;",
        integration: &[PAUSED, STALLED],
        unit: &[],
    },
    Mutation {
        name: "statement-never-waits",
        package: Package::Replication,
        breaks: "a statement whose lease lapsed is refused at once, though its group confirms it a moment later",
        file: "replication/src/driver/reads.rs",
        original: "while waited < CONFIRM_TICKS && self.serving().is_some() {",
        replacement: "while waited > CONFIRM_TICKS && self.serving().is_some() {",
        integration: &[WAITS],
        unit: &[],
    },
    Mutation {
        name: "statement-waits-unbounded",
        package: Package::Replication,
        breaks: "a statement whose group never confirms its primary again waits for good",
        file: "replication/src/driver/reads.rs",
        original: "                (waited, tick) = (waited.saturating_add(1), Instant::now());",
        replacement: "                tick = Instant::now();",
        integration: &[WAITS],
        unit: &[],
    },
    Mutation {
        name: "statement-waits-by-the-wall",
        package: Package::Server,
        breaks: "a statement's wait counts a stall of its process whole, so a freeze within it refuses the statement",
        file: "replication/src/driver/reads.rs",
        original: "                (waited, tick) = (waited.saturating_add(1), Instant::now());",
        replacement: "                (waited, tick) = (waited.saturating_add(u64::try_from(tick.elapsed().as_millis() / period.as_millis().max(1)).unwrap_or(u64::MAX)), Instant::now());",
        integration: &[FROZEN],
        unit: &[],
    },
];
