//! The mutations of the defects the release review found (R-TEST-9). The
//! owner `--owner` makes is told once.

use super::super::{Mutation, Package};

/// Each mechanism taken away, which its test must then fail.
pub const RELEASE_FIXES: [Mutation; 1] = [Mutation {
    name: "owner-made-twice",
    package: Package::Turboreld,
    breaks: "the first user `--owner` makes is set the owner again after it owns the database, and its event told twice",
    file: "turboreld/src/users.rs",
    original: "    if owner && db.owner().map_err(failed)?.as_deref() != Some(name) {",
    replacement: "    if owner {",
    integration: &[],
    unit: &["tests::the_owner_made_is_told_once"],
}];
