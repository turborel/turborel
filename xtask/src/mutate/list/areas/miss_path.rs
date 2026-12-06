//! The mutations of a buffer pool's miss (RULES.md R-TEST-9, D3840,
//! D3841, D3842). They take away XXH3's checksums on the kernels a
//! database registers, for its files, its spill areas and its pages kept
//! in memory, and the loops a digest of parts or a stream is given; the
//! reuse of a frame's buffer, a page read over it cut to its content and a
//! new page's buffer emptied; and a shadow file's granules found once,
//! newest first, and read a run of blocks end to end at a time.

use super::super::{Mutation, Package};

/// The kernels a database registers.
const KERNELS: &str = "src/db/kernels.rs";
/// The integration test of XXH3's checksums on the kernels registered.
const STRIPED: &str = "kernels::the_kernels_registered_run_xxh3_checksums";
/// The unit test of digests on given loops.
const DIGESTS: &str = "hash::xxhash::tests::digests_on_given_loops_are_the_functions_and_run_them";
/// The unit test of pages read over a frame's buffer.
const OVER: &str = "disk::buffer::pool::tests::a_page_read_over_a_frame_s_buffer_is_its_content_alone";
/// A shadow file's read of granules.
const SHADOW_FILE: &str = "src/disk/shadow/file.rs";
/// Blocks read by their reader.
const TRUSTED: &str = "src/disk/block/trusted.rs";
/// The unit test of granules read from side files.
const RUNS_READ: &str = "disk::shadow::tests::reads::granules_with_blocks_end_to_end_are_read_with_one_read";
/// The unit test of payloads read together.
const PAYLOADS: &str = "disk::shadow::tests::reads::payloads_read_together_are_those_read_one_by_one";

/// Each mechanism of the miss broken alone, and the tests that fail.
pub const MISS_PATH: [Mutation; 13] = [
    Mutation {
        name: "xxh3-checksum-off-kernels",
        package: Package::Core,
        breaks: "a database registering kernels checksums by XXH3-64 on them (RULES.md D3840)",
        file: KERNELS,
        original: "Arc::new(Xxh3On(Arc::clone(&kernels))),",
        replacement: "Arc::new(xxhash::Xxh3Hash),",
        integration: &[STRIPED],
        unit: &[],
    },
    Mutation {
        name: "xxh3-spill-off-kernels",
        package: Package::Core,
        breaks: "a spill area's pages are checksummed on the kernels registered (RULES.md D3840)",
        file: KERNELS,
        original: "            st.work.use_checksum(xxh3);\n",
        replacement: "            drop(xxh3);\n",
        integration: &[STRIPED],
        unit: &[],
    },
    Mutation {
        name: "xxh3-memory-pages-off-kernels",
        package: Package::Core,
        breaks: "the pages of a database kept in memory are checksummed on the kernels registered (RULES.md D3840)",
        file: KERNELS,
        original: "            st.pages.use_checksum(Arc::clone(&xxh3));\n",
        replacement: "",
        integration: &[STRIPED],
        unit: &[],
    },
    Mutation {
        name: "xxh3-parts-at-once-scalar",
        package: Package::Core,
        breaks: "a digest of one part runs its stripes on the loops given (RULES.md D3840)",
        file: "src/hash/xxhash.rs",
        original: "        [one] => xxh3_64_on(stripes, one, 0),",
        replacement: "        [one] => xxh3_64(one),",
        integration: &[STRIPED],
        unit: &[DIGESTS],
    },
    Mutation {
        name: "xxh3-stream-blocks-scalar",
        package: Package::Core,
        breaks: "a stream accumulates its whole stripes on the loops given (RULES.md D3840)",
        file: "src/hash/xxhash/stream.rs",
        original: "            self.stripes.accumulate(self.acc, stripes, self.secret.get(from..).unwrap_or_default());",
        replacement: "            Scalar.accumulate(self.acc, stripes, self.secret.get(from..).unwrap_or_default());",
        integration: &[],
        unit: &[DIGESTS],
    },
    Mutation {
        name: "miss-content-uncut",
        package: Package::Core,
        breaks: "a page read over a frame's buffer is cut to its content (RULES.md D3841)",
        file: "src/disk/pager/sealed.rs",
        original: "            content.truncate(len);\n",
        replacement: "",
        integration: &[],
        unit: &[OVER],
    },
    Mutation {
        name: "miss-new-page-stale",
        package: Package::Core,
        breaks: "a page allocated in a frame that held another has no content (RULES.md D3841)",
        file: "src/disk/buffer/pool.rs",
        original: "            Fill::Empty => content.clear(),",
        replacement: "            Fill::Empty => {}",
        integration: &[],
        unit: &[OVER],
    },
    Mutation {
        name: "shadow-held-not-newest",
        package: Package::Core,
        breaks: "a granule held in memory is newer than its block (RULES.md D3842)",
        file: "src/disk/shadow/side.rs",
        original: "            return Some(Held::Memory(content));",
        replacement: "            let _ = content;",
        integration: &[],
        unit: &[RUNS_READ],
    },
    Mutation {
        name: "shadow-run-never-joined",
        package: Package::Core,
        breaks: "a page's granules in one side file are read together (RULES.md D3842)",
        file: SHADOW_FILE,
        original: "std::ptr::eq(run.side, side) && run.fills.end == done",
        replacement: "false",
        integration: &[],
        unit: &[RUNS_READ],
    },
    Mutation {
        name: "shadow-run-any-side",
        package: Package::Core,
        breaks: "a run holds the blocks of one side file alone (RULES.md D3842)",
        file: SHADOW_FILE,
        original: "std::ptr::eq(run.side, side) && run.fills.end == done",
        replacement: "run.fills.end == done",
        integration: &[],
        unit: &[RUNS_READ],
    },
    Mutation {
        name: "shadow-run-not-next",
        package: Package::Core,
        breaks: "a run holds granules next to each other in the read alone (RULES.md D3842)",
        file: SHADOW_FILE,
        original: "std::ptr::eq(run.side, side) && run.fills.end == done",
        replacement: "std::ptr::eq(run.side, side)",
        integration: &[],
        unit: &[RUNS_READ],
    },
    Mutation {
        name: "payloads-never-together",
        package: Package::Core,
        breaks: "blocks end to end are read with one read (RULES.md D3842)",
        file: TRUSTED,
        original: "matches!(pair, [a, b] if b.0.0 == a.0.0.saturating_add(step))",
        replacement: "pair.is_empty()",
        integration: &[],
        unit: &[RUNS_READ],
    },
    Mutation {
        name: "payloads-always-together",
        package: Package::Core,
        breaks: "blocks not end to end are read each on its own (RULES.md D3842)",
        file: TRUSTED,
        original: "matches!(pair, [a, b] if b.0.0 == a.0.0.saturating_add(step))",
        replacement: "pair.len() == 2",
        integration: &[],
        unit: &[RUNS_READ, PAYLOADS],
    },
];
