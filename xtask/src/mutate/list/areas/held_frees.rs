//! The mutations of a free of a page whose frame is held (RULES.md
//! R-TEST-9, D2831) cover a free that refuses a page only latched for a
//! moment by another thread, and one that waits for a pin it should refuse.

use super::super::{Mutation, Package};

/// The file of the pool's frees.
const POOL_FILE: &str = "src/disk/buffer/pool.rs";
/// The unit test of a free waiting out a latch and refusing a pin.
const LATCH_AND_PIN: &str = "disk::buffer::pool::tests::a_free_waits_out_a_latch_another_thread_holds_and_refuses_a_pin";

/// Mechanisms of a free whose removal must fail its test.
pub const HELD_FREES: [Mutation; 2] = [
    Mutation {
        name: "free-refuses-latch",
        package: Package::Core,
        breaks: "a free refuses a page whose frame another thread latches for a moment, as it did before D2831",
        file: POOL_FILE,
        original: "                    if claim::latch_wait(&mut round, rounds) {",
        replacement: "                    if wait && claim::latch_wait(&mut round, rounds) {",
        integration: &[],
        unit: &[LATCH_AND_PIN],
    },
    Mutation {
        name: "free-waits-for-pin",
        package: Package::Core,
        breaks: "a free waits for a pin it should refuse at once",
        file: POOL_FILE,
        original: "                            } else {\n                                0\n",
        replacement: "                            } else {\n                                claim::FREE_PIN_ROUNDS\n",
        integration: &[],
        unit: &[LATCH_AND_PIN],
    },
];
