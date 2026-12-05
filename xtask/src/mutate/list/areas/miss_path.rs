//! The mutations of a buffer pool's miss (RULES.md R-TEST-9, D3840,
//! D3841). They take away XXH3's checksums on the kernels a database
//! registers, for its files, its spill areas and its pages kept in memory,
//! and the loops a digest of parts or a stream is given; and the reuse of
//! a frame's buffer, a page read over it cut to its content and a new
//! page's buffer emptied.

use super::super::{Mutation, Package};

/// The kernels a database registers.
const KERNELS: &str = "src/db/kernels.rs";
/// The integration test of XXH3's checksums on the kernels registered.
const STRIPED: &str = "kernels::the_kernels_registered_run_xxh3_checksums";
/// The unit test of digests on given loops.
const DIGESTS: &str = "hash::xxhash::tests::digests_on_given_loops_are_the_functions_and_run_them";
/// The unit test of pages read over a frame's buffer.
const OVER: &str = "disk::buffer::pool::tests::a_page_read_over_a_frame_s_buffer_is_its_content_alone";

/// Each mechanism of the miss broken alone, and the tests that fail.
pub const MISS_PATH: [Mutation; 7] = [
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
        file: "src/disk/pager.rs",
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
];
