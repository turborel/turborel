//! The mutations of a worker's permit taken with no lock and SERVER.WORKERS
//! read from a kept value (RULES.md R-TEST-9, D4000, D4001). They wake no
//! waiter as one is given back, wake none as a take leaves room, let a
//! fresh taker in while one resumes, have the last resuming to leave wake
//! no fresh taker, take the kept value at any count of publications, and
//! take it at the count that marks none kept.

use super::super::{Mutation, Package};

/// The limit of the workers.
const LIMIT: &str = "server/src/limit.rs";
/// The setting the limit keeps.
const WATCHED: &str = "server/src/limit/watched.rs";
/// The unit test of a give back as a waiter makes ready.
const GIVE_BACK: &str = "limit::hammer::a_give_back_as_a_waiter_makes_ready_is_not_lost";
/// The unit test of a waiter dropped as it is woken.
const PASSED_ON: &str = "limit::hammer::a_waiter_dropped_as_it_is_woken_passes_the_wake_on";
/// The unit test of those resuming let in first.
const RESUMING: &str = "limit::hammer::one_resuming_is_let_in_ahead_of_fresh_takers";
/// The unit test of the kept value read again once a snapshot is published.
const READ_AGAIN: &str = "limit::watched::tests::a_setting_is_read_again_only_once_a_snapshot_is_published";
/// The unit test of the count that marks none kept.
const NONE_KEPT: &str = "limit::watched::tests::the_count_that_marks_none_kept_is_never_taken_as_one";

/// Each mechanism broken alone, and the tests that fail.
pub const PERMIT_COUNT: [Mutation; 6] = [
    Mutation {
        name: "permit-give-back-wakes-none",
        package: Package::Server,
        breaks: "one given back wakes a waiter while one waits (RULES.md D4001)",
        file: LIMIT,
        original: "        self.0.wake((0, 0));\n",
        replacement: "",
        integration: &[],
        unit: &[GIVE_BACK, PASSED_ON],
    },
    Mutation {
        name: "permit-room-wakes-none",
        package: Package::Server,
        breaks: "one taken that leaves room wakes the next while more wait (RULES.md D4001)",
        file: LIMIT,
        original: "        if held.saturating_add(1) < limit {",
        replacement: "        if held.saturating_add(1) < limit.saturating_sub(limit) {",
        integration: &[],
        unit: &[PASSED_ON],
    },
    Mutation {
        name: "permit-fresh-past-resuming",
        package: Package::Server,
        breaks: "a fresh taker takes none while one resumes (RULES.md D4001)",
        file: LIMIT,
        original: "        if class == Class::Fresh && self.resuming.0.load(Ordering::SeqCst) > 0 {",
        replacement: "        if class == Class::Fresh && self.resuming.0.load(Ordering::SeqCst) > usize::MAX.saturating_sub(1) {",
        integration: &[],
        unit: &[RESUMING],
    },
    Mutation {
        name: "permit-last-resuming-wakes-none",
        package: Package::Server,
        breaks: "the last of those resuming to leave wakes a fresh taker (RULES.md D4001)",
        file: LIMIT,
        original: "        if last && self.0.waiting.0.load(Ordering::SeqCst) > 0 {",
        replacement: "        if last && self.0.waiting.0.load(Ordering::SeqCst) > usize::MAX.saturating_sub(1) {",
        integration: &[],
        unit: &[RESUMING],
    },
    Mutation {
        name: "workers-kept-at-any-count",
        package: Package::Server,
        breaks: "SERVER.WORKERS is read again once a snapshot is published (RULES.md D4000)",
        file: WATCHED,
        original: "        if publications != NONE && self.at.load(Ordering::SeqCst) == publications {\n            let value = self.value.load(Ordering::SeqCst);\n            if self.at.load(Ordering::SeqCst) == publications {",
        replacement: "        if publications != NONE && self.at.load(Ordering::SeqCst) != NONE {\n            let value = self.value.load(Ordering::SeqCst);\n            if self.at.load(Ordering::SeqCst) != NONE {",
        integration: &[],
        unit: &[READ_AGAIN],
    },
    Mutation {
        name: "workers-kept-at-none",
        package: Package::Server,
        breaks: "the count that marks no value kept is never taken as a count a value was read at (RULES.md D4000)",
        file: WATCHED,
        original: "        if publications != NONE && self.at.load(Ordering::SeqCst) == publications {",
        replacement: "        if self.at.load(Ordering::SeqCst) == publications {",
        integration: &[],
        unit: &[NONE_KEPT],
    },
];
