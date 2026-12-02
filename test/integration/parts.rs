//! \[DESIGN\] Queries read in parts by morsels, each area's tests in a
//! file of its own (RULES.md D290 to D296). Groupings, joins, windows and
//! set operations run in parallel, spilled or not, a nearest read cut into
//! parts, and a hash index, an R-tree and a full-text index cut into
//! morsels each give the rows the plan run alone gives.

mod crossed_parts;
mod cut_fulltext;
mod cut_graph_json_xml;
mod cut_hash_rtree;
mod empty_morsels;
mod fan_out;
mod grouped_parts;
mod handed_runs;
mod held_left;
mod lateral_parts;
mod left_read_once;
mod looped_parts;
mod nearest_parts;
mod parallel;
mod regrouped_parts;
mod spilled_groups;
mod spilled_joins;
mod spilled_windows;
mod split_pairs;
mod ungrouped_parts;
