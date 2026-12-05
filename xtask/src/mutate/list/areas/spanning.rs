//! The mutations of a spanning database's keyspace, route map and hybrid
//! clock (RULES.md R-TEST-9, D3771, D3772, D3779). A key without its tag,
//! an interval holding its end, a range's old bounds kept, a chain of
//! forwards cut short, a gap in the map read as no end, a clock that does
//! not step past its last reading, and a range number past the clock's
//! bits taken, each broken.

use super::super::{Mutation, Package};

/// The keys' unit tests.
const KEYS: &str = "span::keys::tests::a_rows_key_is_its_tag_then_its_primary_key_ordered_as_sql_compares";
const INTERVALS: &str = "span::keys::tests::an_interval_holds_from_its_least_key_up_to_its_end_alone";
/// The map's unit tests.
const LEARNED: &str = "span::map::tests::a_key_goes_to_the_range_last_learned_to_hold_it";
const FORWARDED: &str = "span::map::tests::a_range_merged_away_is_forwarded_along_its_chain";
const PIECES: &str = "span::map::tests::a_read_is_cut_into_the_pieces_each_range_holds";
/// The clock's unit tests.
const READINGS: &str = "span::clock::tests::a_reading_is_past_every_one_taken_or_seen";
const NAMED: &str = "span::clock::tests::a_clock_names_ranges_below_most_ranges_alone";

/// Each mechanism of the keyspace, the map and the clock taken away, which
/// its tests must then fail.
pub const SPANNING: [Mutation; 7] = [
    Mutation {
        name: "span-key-tag",
        package: Package::Core,
        breaks: "a row's key leaves out its table's tag, so tables' keys mix",
        file: "src/span/keys.rs",
        original: "    let mut key = table_start(tag);",
        replacement: "    let mut key = Vec::new();",
        integration: &[],
        unit: &[KEYS],
    },
    Mutation {
        name: "span-interval-end",
        package: Package::Core,
        breaks: "an interval holds its end, so two ranges hold the key between them",
        file: "src/span/keys.rs",
        original: "self.high.as_deref().is_none_or(|high| key < high)",
        replacement: "self.high.as_deref().is_none_or(|high| key <= high)",
        integration: &[],
        unit: &[INTERVALS],
    },
    Mutation {
        name: "span-map-overlap",
        package: Package::Core,
        breaks: "a range learned keeps what others were thought to hold of its keys",
        file: "src/span/map.rs",
        original: "*r != range && !keys.overlaps(&Interval { low: low.clone(), high: high.clone() })",
        replacement: "*r != range",
        integration: &[],
        unit: &[LEARNED],
    },
    Mutation {
        name: "span-map-forwards",
        package: Package::Core,
        breaks: "a chain of forwards is cut one short of its bound",
        file: "src/span/map.rs",
        original: "        for _ in 0..=FORWARDS {",
        replacement: "        for _ in 0..FORWARDS {",
        integration: &[],
        unit: &[FORWARDED],
    },
    Mutation {
        name: "span-map-gap",
        package: Package::Core,
        breaks: "a gap no range is known to hold runs to the end of the read, over ranges past it",
        file: "src/span/map.rs",
        original: "        (None, next)",
        replacement: "        (None, None)",
        integration: &[],
        unit: &[PIECES],
    },
    Mutation {
        name: "span-clock-step",
        package: Package::Core,
        breaks: "a reading does not step past the last, so two readings of a standing wall clock tie",
        file: "src/span/clock.rs",
        original: "(last.saturating_add(RANGE_SPAN) & !RANGE_MASK) | self.range",
        replacement: "(last & !RANGE_MASK) | self.range",
        integration: &[],
        unit: &[READINGS],
    },
    Mutation {
        name: "span-clock-ranges",
        package: Package::Core,
        breaks: "a range numbered at the clock's bound is given a clock naming range 0",
        file: "src/span/clock.rs",
        original: "        if range >= MOST_RANGES {",
        replacement: "        if range > MOST_RANGES {",
        integration: &[],
        unit: &[NAMED],
    },
];
