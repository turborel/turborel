//! The mutation of the substring search's last step (RULES.md R-TEST-9,
//! D1383) break one rule. The marks it keeps are those of the places
//! the steps before did not search.

use super::super::{Mutation, Package};

/// Mechanisms whose removal must fail the requirements of the last step.
pub const FOUND_TAIL: [Mutation; 1] = [Mutation {
    name: "find-last-step-keeps-the-searched-marks",
    package: Package::Simd,
    breaks: "the last step keeps the marks of the places searched before, not the rest, so a needle past them is missed (RULES.md D1383)",
    file: "simd/src/x86/find.rs",
    original: "    Some((from, !below))",
    replacement: "    Some((from, below))",
    integration: &[],
    unit: &["tests::every_set_finds_the_first_place_of_a_needle_at_every_place"],
}];
