//! The mutations of a free of a page whose frame is held (RULES.md
//! R-TEST-9, D2831) cover a free that refuses at once a page another
//! thread latches for a moment, and one that refuses at once a page
//! another thread pins for a moment.

use super::super::{Mutation, Package};

/// The file of the pool's frees.
const POOL_FILE: &str = "src/disk/buffer/pool.rs";
/// The unit test of a free waiting out a latch and a pin.
const LATCH_AND_PIN: &str = "disk::buffer::pool::tests::a_free_waits_out_a_latch_or_a_pin_another_thread_holds";

/// Mechanisms of a free whose removal must fail its test.
pub const HELD_FREES: [Mutation; 2] = [
    Mutation {
        name: "free-refuses-latch",
        package: Package::Core,
        breaks: "a free refuses at once a page whose frame another thread latches for a moment, as it did before D2831",
        file: POOL_FILE,
        original: "Kept::Latched => claim::FREE_ROUNDS,",
        replacement: "Kept::Latched => 0,",
        integration: &[],
        unit: &[LATCH_AND_PIN],
    },
    Mutation {
        name: "free-refuses-pin",
        package: Package::Core,
        breaks: "a free refuses at once a page whose frame another thread pins for a moment, as it did before D2831",
        file: POOL_FILE,
        original: "Kept::Pinned => claim::FREE_PIN_ROUNDS,",
        replacement: "Kept::Pinned => 0,",
        integration: &[],
        unit: &[LATCH_AND_PIN],
    },
];
