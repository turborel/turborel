//! The mutations of long values of one width (RULES.md R-TEST-9, D1608)
//! cover the record's placing of a column of one width past the bound in
//! its fixed part, a bound moved off the record's room, the bound's own
//! column placed as varying, and a member's rows of vectors read with no
//! kinds of type.

use super::super::{Mutation, Package};

/// The record format.
const RECORD: &str = "src/engine/record.rs";
/// The unit test of the columns each side of the bound.
const WIDE: &str = "engine::record::tests::wide::wide_columns_of_one_width_go_out_of_line_d1608";

/// Mechanisms of long values of one width whose removal must fail their
/// tests.
pub const LONG_VALUES: [Mutation; 4] = [
    Mutation {
        name: "record-wide-in-place",
        package: Package::Core,
        breaks: "a column of one width past IN_PLACE_MOST is placed with those of varying width, so it may go out of line (RULES.md D1608)",
        file: RECORD,
        original: "fixed_width(t).filter(|&w| w <= IN_PLACE_MOST)",
        replacement: "fixed_width(t)",
        integration: &[
            "long_vectors::long_vectors_are_stored_changed_and_deleted_d1608",
            "long_vectors::a_long_fixed_binary_string_is_kept_d1608",
        ],
        unit: &[WIDE, "engine::rows::tests::long_vectors::a_long_vector_is_kept_and_freed_with_its_row_d1608"],
    },
    Mutation {
        name: "record-bound-moved",
        package: Package::Core,
        breaks: "the bound is half the most a record may take on the smallest page (RULES.md D1608)",
        file: RECORD,
        original: "pub const IN_PLACE_MOST: usize = 470;",
        replacement: "pub const IN_PLACE_MOST: usize = 940;",
        integration: &[],
        unit: &[WIDE, "engine::rows::tests::long_vectors::the_bound_in_place_is_half_a_row_on_the_smallest_page_d1608"],
    },
    Mutation {
        name: "record-bound-exclusive",
        package: Package::Core,
        breaks: "a column exactly IN_PLACE_MOST wide keeps its place in the fixed part (RULES.md D1608)",
        file: RECORD,
        original: "|&w| w <= IN_PLACE_MOST",
        replacement: "|&w| w < IN_PLACE_MOST",
        integration: &[],
        unit: &[WIDE],
    },
    Mutation {
        name: "parts-rows-untyped",
        package: Package::Core,
        breaks: "the rows a member gives back are read with the database's kinds of type, so its vectors come back (RULES.md D1608)",
        file: "src/exec/parallel/remote/feed.rs",
        original: "Message::decode_with(&bytes, &shared.types)",
        replacement: "Message::decode(&bytes)",
        integration: &["long_vectors::spread::long_vectors_are_read_in_parts_spread_over_members_d1608"],
        unit: &[],
    },
];
