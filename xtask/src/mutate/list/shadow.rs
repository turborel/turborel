//! The mutations of shadow files (RULES.md R-TEST-9) cover a granule held
//! once in its side file, after a cut too, what recovery takes a torn
//! block for, and the size below which a granule is read from the file.

use super::{Mutation, Package};

/// The mutations of shadow files, in the order they run.
pub const SHADOW: [Mutation; 6] = [
    Mutation {
        name: "side-granule-once",
        package: Package::Core,
        breaks: "a granule of a shadow file written again is appended, so its side file grows by what is rewritten",
        file: "src/disk/shadow/side.rs",
        original: "            if let Some(&block) = self.granules.get(&number).or_else(|| self.stale.get(&number)) {",
        replacement: "            if let Some(&block) = self.stale.get(&number) {",
        integration: &[],
        unit: &[
            "disk::shadow::tests::a_granule_written_again_takes_its_block",
            "disk::shadow::tests::bounded::a_side_file_holds_each_granule_once_whatever_writes_cover_it",
            "disk::shadow::tests::bounded::captures_go_over_the_blocks_of_their_granules",
        ],
    },
    Mutation {
        name: "side-stale-block-taken-again",
        package: Package::Core,
        breaks: "a granule of a shadow file written again after a cut is appended, so a file cut and grown again grows its side file each time",
        file: "src/disk/shadow/side.rs",
        original: "            if let Some(&block) = self.granules.get(&number).or_else(|| self.stale.get(&number)) {",
        replacement: "            if let Some(&block) = self.granules.get(&number) {",
        integration: &[],
        unit: &[
            "disk::shadow::tests::a_granule_written_again_takes_its_block",
            "disk::shadow::tests::bounded::a_side_file_holds_each_granule_once_whatever_writes_cover_it",
        ],
    },
    Mutation {
        name: "side-synced-before-commit",
        package: Package::Core,
        breaks: "a shadow file's commit block can reach the disk with a block before it written over and torn",
        file: "src/disk/shadow/file.rs",
        original: "        blocks.sync(Durability::Full)?;\n        Ok(blocks)",
        replacement: "        Ok(blocks)",
        integration: &[],
        unit: &["disk::shadow::tests::a_block_damaged_before_a_commit_block_is_refused"],
    },
    Mutation {
        name: "side-damage-refused",
        package: Package::Core,
        breaks: "a shadow file's block damaged before a commit block is taken for a crash, and the commit is lost",
        file: "src/disk/shadow/side.rs",
        original: "            && (ended != Ended::Open || ends_whole(&blocks)?)",
        replacement: "            && ended != Ended::Open",
        integration: &[],
        unit: &["disk::shadow::tests::a_block_damaged_before_a_commit_block_is_refused"],
    },
    Mutation {
        name: "shadow-committed-bound",
        package: Package::Core,
        breaks: "a granule in the upper half of a shadow file is taken for zeros, so writing part of it loses the rest",
        file: "src/disk/shadow/file.rs",
        original: "pending.committed.is_some_and(|size| start < size)",
        replacement: "pending.committed.is_some_and(|size| start < size / 2)",
        integration: &[],
        unit: &["disk::shadow::tests::a_granule_written_in_part_keeps_the_rest_of_the_file"],
    },
    Mutation {
        name: "side-half-made-refused",
        package: Package::Core,
        breaks: "a side file a crash left half made refuses its database at every start",
        file: "src/disk/shadow/side.rs",
        original: "            Err(e) if half_made(&*at.fs, &side, &e)? => {",
        replacement: "            Err(e) if half_made(&*at.fs, &side, &e)? && which > SIDES.len() => {",
        integration: &[],
        unit: &["disk::shadow::tests::made::a_side_file_left_half_made_is_thrown_away"],
    },
];
