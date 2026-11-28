//! The mutations of a comparison with the empty string judged of a lane
//! read whole (RULES.md R-TEST-9, D1375): the comparison of each length
//! with 0, a null's row, and the chunks the lane is read of.

use super::super::{Mutation, Package};

/// The file the comparison is judged in.
const JUDGED: &str = "src/engine/columns/judged/lengths.rs";

/// The file a lane is read whole in.
const READ: &str = "src/engine/columns/scan/lengths.rs";

/// Lengths read whole keep the rows their comparison with 0 keeps.
const KEPT: &str = "engine::columns::judged::lengths::tests::a_lanes_lengths_read_whole_keep_the_rows_their_comparison_with_0_keeps";

/// A lane read whole gives every row's length.
const WHOLE: &str = "engine::columns::judged::lengths::tests::a_lane_read_whole_gives_every_rows_length";

/// Mechanisms whose removal must fail the requirements of a comparison
/// with the empty string judged of a lane read whole.
pub const LANE_RUNS: [Mutation; 3] = [
    Mutation {
        name: "lane-whole-comparison-turned",
        package: Package::Core,
        breaks: "a run judged of its lane read whole keeps the rows its comparison with 0 does not (RULES.md D1375)",
        file: JUDGED,
        original: "kept_by_runs(None, |length| op.holds(length.cmp(&0)))",
        replacement: "kept_by_runs(None, |length| !op.holds(length.cmp(&0)))",
        integration: &[],
        unit: &[KEPT],
    },
    Mutation {
        name: "lane-whole-null-kept",
        package: Package::Core,
        breaks: "a run judged of its lane read whole by the kernel keeps a null's row by the length its slot holds (RULES.md D1375)",
        file: JUDGED,
        original: "(lengths.nulls.as_ref(), None)",
        replacement: "(None, None)",
        integration: &[],
        unit: &[KEPT],
    },
    Mutation {
        name: "lane-whole-read-of-the-texts",
        package: Package::Core,
        breaks: "a lane read whole reads the text's own chunks in place of the lane's (RULES.md D1375)",
        file: READ,
        original: "zone_words(lane, reading, (group.lane_key(column), &LENGTH), (from, to))",
        replacement: "zone_words(lane, reading, (column, &LENGTH), (from, to))",
        integration: &[],
        unit: &[WHOLE],
    },
];
