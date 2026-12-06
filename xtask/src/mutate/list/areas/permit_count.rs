//! The mutations of a worker's permit taken with no lock and SERVER.WORKERS
//! read from a kept value (RULES.md R-TEST-9, D4000, D4001). They wake no
//! waiter as one is given back, wake none as a take leaves room, take the
//! kept value at any count of publications, and take it at the count that
//! marks none kept.

use super::super::{Mutation, Package};

/// The limit of the workers.
const LIMIT: &str = "server/src/limit.rs";
/// The setting the limit keeps.
const WATCHED: &str = "server/src/limit/watched.rs";
/// The unit test of a give back as a waiter makes ready.
const GIVE_BACK: &str = "limit::hammer::a_give_back_as_a_waiter_makes_ready_is_not_lost";
/// The unit test of a waiter dropped as it is woken.
const PASSED_ON: &str = "limit::hammer::a_waiter_dropped_as_it_is_woken_passes_the_wake_on";
/// The unit test of the kept value read again once a snapshot is published.
const READ_AGAIN: &str = "limit::watched::tests::a_setting_is_read_again_only_once_a_snapshot_is_published";
/// The unit test of the count that marks none kept.
const NONE_KEPT: &str = "limit::watched::tests::the_count_that_marks_none_kept_is_never_taken_as_one";

/// Each mechanism broken alone, and the tests that fail.
pub const PERMIT_COUNT: [Mutation; 4] = [
    Mutation {
        name: "permit-give-back-wakes-none",
        package: Package::Server,
        breaks: "one given back wakes a waiter while one waits (RULES.md D4001)",
        file: LIMIT,
        original: "        if self.0.wanted() {\n            self.0.freed.notify_one();\n        }\n",
        replacement: "",
        integration: &[],
        unit: &[GIVE_BACK, PASSED_ON],
    },
    Mutation {
        name: "permit-room-wakes-none",
        package: Package::Server,
        breaks: "one taken that leaves room wakes the next while more wait (RULES.md D4001)",
        file: LIMIT,
        original: "        if room && self.waiting.0.load(Ordering::SeqCst) > own {",
        replacement: "        if room && own > usize::MAX.saturating_sub(1) {",
        integration: &[],
        unit: &[PASSED_ON],
    },
    Mutation {
        name: "workers-kept-at-any-count",
        package: Package::Server,
        breaks: "SERVER.WORKERS is read again once a snapshot is published (RULES.md D4000)",
        file: WATCHED,
        original: "            if self.at.load(Ordering::SeqCst) == publications {",
        replacement: "            if self.at.load(Ordering::SeqCst) != NONE {",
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
