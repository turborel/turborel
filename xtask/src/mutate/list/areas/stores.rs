//! Mutations of a database's files in a store and of its copies
//! (RULES.md R-TEST-9, D1530 to D1546), each breaking one mechanism.

use super::super::{Mutation, Package};

/// Each mechanism of the store and of copies broken alone, and the tests
/// that fail.
pub const STORES: [Mutation; 7] = [
    Mutation {
        name: "store-manifest-taken-not-fenced",
        package: Package::Core,
        breaks: "a claimant whose next manifest another put goes on as if its commit were durable (D1534)",
        file: "src/disk/store/space.rs",
        original: "        if !put_new(shared, &keys::manifest(&self.name, next.seq), &next.encode())? {\n            self.fenced",
        replacement: "        if !put_new(shared, &keys::manifest(&self.name, next.seq), &next.encode())? && false {\n            self.fenced",
        integration: &["store::backend::a_newer_claimant_fences_the_older"],
        unit: &[],
    },
    Mutation {
        name: "store-frame-digest-unchecked",
        package: Package::Core,
        breaks: "an object whose digest does not match is read as whole (D1532)",
        file: "src/disk/store/frame.rs",
        original: "    if xxh3_64(framed) != stored {",
        replacement: "    if xxh3_64(framed) != stored && false {",
        integration: &[],
        unit: &["disk::store::frame::tests::objects_check_themselves"],
    },
    Mutation {
        name: "store-sweep-takes-live",
        package: Package::Core,
        breaks: "the sweep removes objects a kept manifest still names (D1541)",
        file: "src/disk/store/collect.rs",
        original: "            if taken(ver) && !is_live(shared, (&live, &space.name), (kind, file, index, ver))? {",
        replacement: "            if taken(ver) {",
        integration: &["store::copies::versions_no_copy_reads_are_swept"],
        unit: &[],
    },
    Mutation {
        name: "store-pinned-checkpoint-let-go",
        package: Package::Core,
        breaks: "a checkpoint a copy is pinned to is let go, and its objects swept from under the copy (D1541)",
        file: "src/disk/store/versions.rs",
        original: " || pins.iter().any(|p| p.through == k.through)",
        replacement: "",
        integration: &["store::copies::versions_no_copy_reads_are_swept"],
        unit: &[],
    },
    Mutation {
        name: "copy-position-ignored",
        package: Package::Core,
        breaks: "a copy as of a position is made of the newest checkpoint, past the point (D1538)",
        file: "src/db/backup/copies.rs",
        original: "        RecoveryTarget::Position(p) => k.through <= p.0,",
        replacement: "        RecoveryTarget::Position(_) => true,",
        integration: &["store::copies::a_copy_is_made_as_of_a_position_a_point_or_a_time"],
        unit: &[],
    },
    Mutation {
        name: "store-cache-unsynced-held",
        package: Package::Core,
        breaks: "unsynced writes past the cache's bound are held, not put early, so the cache grows past it (D1535)",
        file: "src/disk/store/handle.rs",
        original: "        let past = self.shared.cache.dirtied(chunk_bytes(made));\n        if !past {",
        replacement: "        let past = self.shared.cache.dirtied(chunk_bytes(made));\n        if !past || made > 0 {",
        integration: &["store::backend::the_cache_holds_no_more_than_its_bound"],
        unit: &[],
    },
    Mutation {
        name: "undo-earlier-life-followed",
        package: Package::Core,
        breaks: "a version committed before the undo store's life began is followed to a position of the new life (D1546)",
        file: "src/engine/rows/undo.rs",
        original: "            && made < self.life.load(Ordering::Acquire)",
        replacement: "            && false",
        integration: &[],
        unit: &["engine::rows::undo::tests::a_new_life_of_the_undo_store_is_never_read_for_an_earlier_one"],
    },
];
