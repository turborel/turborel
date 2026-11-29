//! The mutations of a comparison with the empty string judged of a lane
//! read whole (RULES.md R-TEST-9, D1375) cover the comparison of each
//! length with 0, a null's row judged, and a null's row read; and of one
//! judged of the lane's runs with no length written (RULES.md D1430), a
//! run's comparison, and a chunk with a null.

use super::super::{Mutation, Package};

/// The file the comparison is judged in.
const JUDGED: &str = "src/engine/columns/judged/lengths.rs";

/// The file a lane is read whole in.
const READ: &str = "src/engine/columns/scan/lengths.rs";

/// Lengths read whole keep the rows their comparison with 0 keeps.
const KEPT: &str = "engine::columns::judged::lengths::tests::a_lanes_lengths_read_whole_keep_the_rows_their_comparison_with_0_keeps";

/// A lane read whole gives every row's length.
const WHOLE: &str = "engine::columns::judged::lengths::tests::a_lane_read_whole_gives_every_rows_length";

/// Lengths judged of a lane's runs keep the rows compared so.
const RAN: &str = "engine::columns::judged::lengths::tests::a_lanes_runs_judged_with_no_length_written_keep_the_rows_compared_so";

/// Mechanisms whose removal must fail the requirements of a comparison
/// with the empty string judged of a lane read whole.
pub const LANE_RUNS: [Mutation; 5] = [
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
        name: "lane-whole-nulls-dropped",
        package: Package::Core,
        breaks: "a lane read whole gives a null's row the length its slot holds (RULES.md D1375)",
        file: READ,
        original: "let lengths = Ints::new(units, 0, nulls_of(nulls));",
        replacement: "let lengths = Ints::new(units, 0, None);",
        integration: &[],
        unit: &[WHOLE],
    },
    Mutation {
        name: "lane-kept-run-turned",
        package: Package::Core,
        breaks: "a run judged of its lane's runs keeps the rows of the runs its comparison with 0 does not (RULES.md D1430)",
        file: "src/engine/columns/runs.rs",
        original: "if keeps(value) {",
        replacement: "if !keeps(value) {",
        integration: &[],
        unit: &[RAN],
    },
    Mutation {
        name: "lane-kept-null-passed",
        package: Package::Core,
        breaks: "a run judged of its lane's runs keeps a null's row by the length its run holds (RULES.md D1430)",
        file: "src/engine/columns.rs",
        original: "if !self.nulls.get(first..last)",
        replacement: "if false && !self.nulls.get(first..last)",
        integration: &[],
        unit: &[RAN],
    },
];
