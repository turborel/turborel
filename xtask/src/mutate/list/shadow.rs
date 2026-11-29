//! The mutations of shadow files (RULES.md R-TEST-9) cover a granule held
//! once in its side file, what recovery takes a torn block for, and the
//! size below which a granule is read from the file.

use super::{Mutation, Package};

/// The mutations of shadow files, in the order they run.
pub const SHADOW: [Mutation; 4] = [
    Mutation {
        name: "side-granule-once",
        package: Package::Core,
        breaks: "a granule of a shadow file written again is appended, so its side file grows by what is rewritten",
        file: "src/disk/shadow/side.rs",
        original: "            (Some(spot), Some(blocks)) => blocks.overwrite(spot.block, &payload, spot.payload_len()).map(|()| spot.block)?,",
        replacement: "            (Some(spot), Some(blocks)) if false => blocks.overwrite(spot.block, &payload, spot.payload_len()).map(|()| spot.block)?,",
        integration: &[],
        unit: &["disk::shadow::tests::a_granule_written_again_takes_its_block"],
    },
    Mutation {
        name: "side-synced-before-commit",
        package: Package::Core,
        breaks: "a shadow file's commit block can reach the disk with a block before it written over and torn",
        file: "src/disk/shadow/file.rs",
        original: "        blocks.sync(Durability::Full)?;\n        blocks.append(&encode(&Op::Commit))?;",
        replacement: "        blocks.append(&encode(&Op::Commit))?;",
        integration: &[],
        unit: &["disk::shadow::tests::a_block_damaged_before_a_commit_block_is_refused"],
    },
    Mutation {
        name: "side-damage-refused",
        package: Package::Core,
        breaks: "a shadow file's block damaged before a commit block is taken for a crash, and the commit is lost",
        file: "src/disk/shadow/side.rs",
        original: "            && (committed || ends_committed(&blocks)?)",
        replacement: "            && committed",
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
];
