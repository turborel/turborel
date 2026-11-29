//! The mutations of the defects the release review found (R-TEST-9). The
//! owner `--owner` makes is told once, and Mercator variant B without its
//! standard parallel is refused.

use super::super::{Mutation, Package};

/// Each mechanism taken away, which its test must then fail.
pub const RELEASE_FIXES: [Mutation; 2] = [
    Mutation {
        name: "owner-made-twice",
        package: Package::Turboreld,
        breaks: "the first user `--owner` makes is set the owner again after it owns the database, and its event told twice",
        file: "turboreld/src/users.rs",
        original: "    if owner && db.owner().map_err(failed)?.as_deref() != Some(name) {",
        replacement: "    if owner {",
        integration: &[],
        unit: &["tests::the_owner_made_is_told_once"],
    },
    Mutation {
        name: "mercator-b-parallel-at-equator",
        package: Package::Core,
        breaks: "Mercator variant B without its standard parallel reads it as 0, the equator, not F15",
        file: "src/spatial/srs/projection/cylindrical.rs",
        original: "e.m(params.parallel1.ok_or_else(missing)?)",
        replacement: "e.m(params.parallel1.unwrap_or_default())",
        integration: &[],
        unit: &["spatial::srs::tests::projections::mercator_variant_b_needs_its_standard_parallel"],
    },
];
