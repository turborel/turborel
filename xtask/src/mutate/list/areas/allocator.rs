//! The mutations of the jemalloc allocator (RULES.md R-TEST-9, D765)
//! cover an alignment asked of jemalloc for a size smaller than it, the
//! alignment asked as its logarithm, and zeroed memory asked zeroed.

use super::super::{Mutation, Package};

/// The allocator.
const FILE: &str = "jemalloc/src/lib.rs";
/// The unit test of sizes and alignments.
const ALIGNED: &str = "tests::every_size_and_alignment_is_allocated_aligned_and_freed";
/// The unit test of the flags.
const FLAGS: &str = "tests::flags_ask_an_alignment_only_beyond_what_jemalloc_gives";

/// Mechanisms of the allocator whose removal must fail its tests.
pub const ALLOCATOR: [Mutation; 3] = [
    Mutation {
        name: "jemalloc-small-size-unaligned",
        package: Package::Jemalloc,
        breaks: "an alignment larger than the size allocated is asked of jemalloc, which aligns a size only to itself (RULES.md D765)",
        file: FILE,
        original: "    if align <= MIN_ALIGN && align <= size {",
        replacement: "    if align <= MIN_ALIGN {",
        integration: &[],
        unit: &[ALIGNED, FLAGS],
    },
    Mutation {
        name: "jemalloc-alignment-halved",
        package: Package::Jemalloc,
        breaks: "`MALLOCX_ALIGN` is the alignment's base-2 logarithm (RULES.md D765)",
        file: FILE,
        original: "c_int::try_from(align.trailing_zeros())",
        replacement: "c_int::try_from(align.trailing_zeros().saturating_sub(1))",
        integration: &[],
        unit: &[ALIGNED, FLAGS],
    },
    Mutation {
        name: "jemalloc-zeroed-unasked",
        package: Package::Jemalloc,
        breaks: "memory allocated zeroed is asked of jemalloc with `MALLOCX_ZERO` (RULES.md D765)",
        file: FILE,
        original: "flags(layout.align(), layout.size()) | MALLOCX_ZERO;",
        replacement: "flags(layout.align(), layout.size());",
        integration: &[],
        unit: &["tests::zeroed_memory_reads_zero"],
    },
];
