//! The mutations of a wave's merge with its texts shared (RULES.md
//! R-TEST-9, D1411): a chunk kept shared only where the partitions take
//! half of it, judged by the octets every partition took, and the texts
//! of every other copied out where their groups' spans tell.

use super::super::{Mutation, Package};

/// Shared texts give the groups and keep no chunk past twice its texts.
const BOUND: &str = "exec::parallel::grouped::waves::shared::tests::shared_texts_give_the_groups_and_keep_no_chunk_past_twice_its_texts";

/// A chunk is judged by what every partition takes of it.
const JUDGED: &str = "exec::parallel::grouped::waves::shared::tests::a_chunk_is_judged_by_what_every_partition_takes_of_it";

/// A chunk shared is never written and settles to the same texts.
const SETTLED: &str = "exec::table::keys::texts::tests::a_chunk_shared_is_never_written_and_settles_to_the_same_texts";

/// A grouping by texts gives the same groups whichever chunks are shared.
const GROUPS: &str = "exec::parallel::grouped::waves::tests::shared::a_grouping_by_texts_gives_the_same_groups_whichever_chunks_are_shared";

/// Mechanisms whose removal must fail the requirements of a wave's merge
/// with its texts shared.
pub const SHARED_CHUNKS: [Mutation; 3] = [
    Mutation {
        name: "every-shared-chunk-kept",
        package: Package::Core,
        breaks: "a chunk is kept shared whatever the partitions take of it, so a chunk of a few new texts holds its whole room past the wave (RULES.md D1411)",
        file: "src/exec/parallel/grouped/waves/shared.rs",
        original: "Sharing::Bound => self.octets.get(n).is_some_and(|sum| sum.load(Ordering::Relaxed).saturating_mul(2) >= room),",
        replacement: "Sharing::Bound => self.octets.get(n).is_some(),",
        integration: &[],
        unit: &[BOUND, JUDGED],
    },
    Mutation {
        name: "shared-octets-not-counted",
        package: Package::Core,
        breaks: "the octets the partitions take of a chunk are not added to the wave's sums, so every chunk is copied out and nothing is shared (RULES.md D1411)",
        file: "src/exec/parallel/grouped/waves/shared.rs",
        original: "sum.fetch_add(octets, Ordering::Relaxed);",
        replacement: "sum.fetch_add(0, Ordering::Relaxed);",
        integration: &[],
        unit: &[BOUND],
    },
    Mutation {
        name: "settled-spans-not-rewritten",
        package: Package::Core,
        breaks: "a text copied out of a chunk let go is not where its group's span tells, so the group reads the empty chunk (RULES.md D1411)",
        file: "src/exec/table/keys/texts.rs",
        original: "*slot = moved;",
        replacement: "*slot = Span { chunk: moved.chunk, ..span };",
        integration: &[],
        unit: &[SETTLED, GROUPS],
    },
];
