//! Each area's mutations, in the order they run, after the core's.

mod access;
mod alike_runs;
mod allocator;
mod altered_tables;
mod analyze;
mod analyze_more;
mod batches;
mod btree;
mod budget;
mod bulk;
mod call_modes;
mod capabilities;
mod char_strings;
mod checkpoint;
mod checkpoint_cost;
mod client_sync;
mod coded_hashes;
mod commit_path;
mod commit_stamps;
mod compiled;
mod computed_keys;
mod conditions;
mod connection_ends;
mod copy_columns;
mod cost_model;
mod cut_hash_rtree;
mod explain_unrun;
mod io_path;
mod owner_recovery;
// The count's mutations, beside the areas as `list.rs` holds no more
// modules.
#[path = "count.rs"]
mod count;
mod counted_groups;
mod debugger;
mod debugger_api;
mod declared_types;
mod kept_costs;
mod keyed_loads;
mod lane_runs;
mod memory_limit;
mod mended_lookups;
mod open_time;
mod write_costs;
// The measures of codes' mutations, beside the areas as `list.rs` holds
// no more modules.
#[path = "vector_codes.rs"]
mod vector_codes;
// The decode kernels' mutations, beside the areas as `list.rs` holds no
// more modules.
mod alloc;
#[path = "decode.rs"]
mod decode;
mod dirty_frames;
mod distinct_aggregates;
mod durable;
mod exact_waits;
mod exports;
mod expr;
mod fetch_path;
mod held_frees;
// The estimator's, beside the areas as `list.rs` holds no more modules.
mod client_memory;
#[path = "estimates.rs"]
mod estimates;
mod first_groups;
mod followed_history;
mod formats;
mod found_tail;
mod fragments;
mod fulltext_cuts;
mod graph_json_xml_cuts;
mod graph_linked;
mod group_table;
mod group_tables;
mod grouped_parts;
mod hand_over;
mod handed_runs;
mod histories;
mod hot_rows;
mod icons;
mod implied_edges;
mod in_place;
mod index_cuts;
mod insert_values;
mod ivf_logged;
mod join_build;
mod join_estimates;
mod join_table;
mod joins;
mod kernels;
mod lane_parse;
mod late;
mod lateral_steps;
mod like_coded;
mod like_entries;
mod like_pieces;
mod links;
mod live_sizes;
mod liveness;
mod load_limits;
mod logins;
mod long_values;
mod mark_joins;
mod member_tls;
mod monitoring;
mod morsel_memory;
mod narrow_totals;
mod narrowed_windows;
mod oltp;
mod operator_bounds;
mod order_entry;
mod order_entry_allocs;
mod orders;
mod outer_steps;
mod own_copies;
mod pair_top;
mod parallel;
mod parallel_builds;
mod parameter_defaults;
mod placed_rows;
mod planning_statistics;
mod point_ops;
mod probed_subqueries;
mod range_joins;
mod range_path;
mod range_reads;
mod release_fixes;
mod reopened;
mod retained;
mod review_fixes;
mod rewrites;
mod row_path;
mod scan_cuts;
mod semi_joins;
mod served_databases;
mod server_lines;
mod set_types;
mod shared_chunks;
mod shared_lines;
mod shared_work;
mod similar;
mod single_spread;
mod skipping;
mod sorts;
mod spilled_joins;
mod split_pairs;
mod spread_parts;
mod stalls;
mod statistics;
mod steady;
mod stores;
mod sub_part_order;
mod subquery_plans;
mod table_activity;
mod text_lanes;
mod tls_default;
mod tls_offer;
mod trained_builds;
mod transfer;
mod tree_path;
mod txn_layer;
mod undo_memory;
mod unnesting;
mod unread_texts;
mod uuid;
mod vetted;
mod walk_shares;
mod wide_parts;
mod widths;
mod windows_batched;
mod xml_runs;
mod xxhash;

use super::Mutation;

/// The core's mutations, then those of the mechanisms beside it.
pub fn core() -> [&'static [Mutation]; 41] {
    [
        &super::MUTATIONS,
        &super::assertions::ASSERTIONS,
        &super::hash::HASH,
        &super::rekey::REKEY,
        &super::KEPT,
        &super::READERS,
        &super::READS,
        &super::COLLATIONS,
        &super::character_sets::CHARACTER_SETS,
        &super::TAILORINGS,
        &super::sql2023::SQL2023,
        &super::regex::REGEX,
        &super::regex_vectors::REGEX_VECTORS,
        &super::SHADOW,
        &super::backup::BACKUP,
        &super::backup_targets::BACKUP_TARGETS,
        &oltp::OLTP,
        &order_entry::ORDER_ENTRY,
        &txn_layer::TXN_LAYER,
        &checkpoint::CHECKPOINT,
        &io_path::IO_PATH,
        &btree::BTREE,
        &row_path::ROW_PATH,
        &monitoring::MONITORING,
        &bulk::BULK,
        &steady::STEADY_PLANS,
        &alloc::ALLOC,
        &order_entry_allocs::ORDER_ENTRY_ALLOCS,
        &char_strings::CHAR_STRINGS,
        &commit_path::COMMIT_PATH,
        &dirty_frames::DIRTY_FRAMES,
        &range_path::RANGE_PATH,
        &point_ops::POINT_OPS,
        &range_reads::RANGE_READS,
        &review_fixes::REVIEW_FIXES,
        &checkpoint_cost::CHECKPOINT_COST,
        &load_limits::LOAD_LIMITS,
        &lane_parse::LANE_PARSE,
        &operator_bounds::OPERATOR_BOUNDS,
        &access::ACCESS,
        &widths::WIDTHS,
    ]
}

/// Every area's mutations, in the order they run.
pub fn all() -> impl Iterator<Item = &'static [Mutation]> {
    first().into_iter().chain(second()).chain(planner())
}

/// The first half of the areas, in order.
fn first() -> [&'static [Mutation]; 37] {
    [
        &super::predicates::PREDICATES,
        &super::psm::PSM,
        &super::modules::MODULES,
        &super::ptf::PTF,
        &super::sequences::SEQUENCES,
        &super::generated::GENERATED,
        &super::truncate::TRUNCATE,
        &super::contents::CONTENTS,
        &super::nulls::NULLS,
        &super::with::WITH,
        &super::search_cycle::SEARCH_CYCLE,
        &super::composite::COMPOSITE,
        &super::distinct::DISTINCT,
        &super::bigint::BIGINT,
        &super::wide_exact::WIDE_EXACT,
        &super::call_floor::CALL_FLOOR,
        &super::compiled_points::COMPILED_POINTS,
        &super::patched::PATCHED,
        &super::distinct_predicate::DISTINCT_PREDICATE,
        &super::partitioned_joins::PARTITIONED_JOINS,
        &super::grouping_sets::GROUPING_SETS,
        &super::listagg::LISTAGG,
        &super::null_ordering::NULL_ORDERING,
        &super::windows::WINDOWS,
        &super::window_values::WINDOW_VALUES,
        &super::window_nested::WINDOW_NESTED,
        &super::window_distinct::WINDOW_DISTINCT,
        &super::width_bucket::WIDTH_BUCKET,
        &super::filter::FILTER,
        &super::user_limits::USER_LIMITS,
        &super::sign_in::SIGN_INS,
        &super::default_roles::DEFAULT_ROLES,
        &super::user_admin::USER_ADMIN,
        &super::operator::OPERATOR,
        &super::cutoff::CUTOFFS,
        &super::user_reach::USER_REACH,
        &super::statement_log::STATEMENT_LOG,
    ]
}

/// The second half of the areas, in order, unnesting's last.
fn second() -> [&'static [Mutation]; 48] {
    [
        &super::hypothetical::HYPOTHETICAL,
        &super::distribution::DISTRIBUTION,
        &super::order_by::ORDER_BY,
        &super::dependencies::DEPENDENCIES,
        &super::limits::LIMITS,
        &super::bounded::BOUNDED_FETCH,
        &super::set_probes::SET_PROBES,
        &super::patterns::PATTERNS,
        &super::merge::MERGE,
        &super::diagnostics::DIAGNOSTICS,
        &conditions::CONDITIONS,
        &super::triggers::TRIGGERS,
        &super::routines::ROUTINES,
        &super::overloading::OVERLOADING,
        &super::roles::ROLES,
        &super::array_targets::ARRAY_TARGETS,
        &super::explain::EXPLAIN,
        &super::view_defaults::VIEW_DEFAULTS,
        &super::lobs::LOBS,
        &super::multisets::MULTISETS,
        &super::structured::STRUCTURED,
        &super::temporal::TEMPORAL,
        &super::temporal_references::TEMPORAL_REFERENCES,
        &super::system_versioned::SYSTEM_VERSIONED,
        &super::rename::RENAME,
        &altered_tables::ALTERED_TABLES,
        &super::savepoints::SAVEPOINTS,
        &super::graph_catalog::GRAPH_CATALOG,
        &super::graph_native::GRAPH_NATIVE,
        &super::vector_indexes::VECTOR_INDEXES,
        &super::vector_embed::VECTOR_EMBED,
        &super::vector_hybrid::VECTOR_HYBRID,
        &super::vector::VECTOR,
        &super::delta_tables::DELTA_TABLES,
        &count::COUNT,
        &distinct_aggregates::DISTINCT_AGGREGATES,
        &rewrites::REWRITES,
        &unnesting::UNNESTING,
        &subquery_plans::SUBQUERY_PLANS,
        &insert_values::INSERT_VALUES,
        &set_types::SET_TYPES,
        &expr::EXPR,
        &sorts::SORTS,
        &estimates::ESTIMATES,
        &analyze::ANALYZE,
        &analyze_more::ANALYZE_MORE,
        &windows_batched::WINDOWS_BATCHED,
        &statistics::STATISTICS,
    ]
}

/// The planner's newest areas, in the order they run.
fn planner() -> [&'static [Mutation]; 18] {
    [
        &super::workers::WORKERS,
        &join_estimates::JOIN_ESTIMATES,
        &range_joins::RANGE_JOINS,
        &cost_model::COST_MODEL,
        &orders::ORDERS,
        &probed_subqueries::PROBED_SUBQUERIES,
        &transfer::TRANSFER,
        &super::dead_entries::DEAD_ENTRIES,
        &super::key_plans::KEY_PLANS,
        &tree_path::TREE_PATH,
        &commit_stamps::COMMIT_STAMPS,
        &write_costs::WRITE_COSTS,
        &fetch_path::FETCH_PATH,
        &explain_unrun::EXPLAIN_UNRUN,
        &shared_work::SHARED_WORK,
        &planning_statistics::PLANNING_STATISTICS,
        &implied_edges::IMPLIED_EDGES,
        &computed_keys::COMPUTED_KEYS,
    ]
}

/// The areas run after the planner's, in order. JSON's, full text's and
/// the graphs' come first, then XML's, the plug-ins', and the lists of
/// `last`, `closing`, `grouping` and `newest`.
pub fn late() -> impl Iterator<Item = &'static [Mutation]> {
    let json: [&'static [Mutation]; 18] = [
        &super::projection::PROJECTION,
        &super::json::JSON,
        &super::json_path::JSON_PATH,
        &super::json_type::JSON_TYPE,
        &super::json_index::JSON_INDEX,
        &super::expression_index::EXPRESSION_INDEX,
        &super::case_folding::CASE_FOLDING,
        &super::index_capabilities::INDEX_CAPABILITIES,
        &super::json_table::JSON_TABLE,
        &super::fulltext::FULLTEXT,
        &super::fulltext_languages::FULLTEXT_LANGUAGES,
        &super::sqlmm_fulltext::SQLMM_FULLTEXT,
        &super::t621::T621,
        &super::graph_syntax::GRAPH_SYNTAX,
        &super::graph_search::GRAPH_SEARCH,
        &super::graph_search::algorithms::GRAPH_ALGO,
        &super::graph_gql::GRAPH_GQL,
        &super::graph_search::choice::GRAPH_SEARCH_CHOICE,
    ];
    let xml: [&'static [Mutation]; 17] = [
        &super::inessential::INESSENTIAL,
        &super::xquery::XQUERY,
        &super::xquery_functions::XQUERY_FUNCTIONS,
        &super::xquery_statics::XQUERY_STATICS,
        &super::xml_publishing::XML_PUBLISHING,
        &super::xml_composite::XML_COMPOSITE,
        &super::xml_map::XML_MAP,
        &super::xml_index::XML_INDEX,
        &super::xquery_eval::XQUERY_EVAL,
        &super::xml_schema::XML_SCHEMA,
        &super::xml_schema_catalog::XML_SCHEMA_CATALOG,
        &super::short_names::SHORT_NAMES,
        &super::information::INFORMATION,
        &super::stamps::STAMPS,
        &super::xml_scoped::XML_SCOPED,
        &super::xquery_modules::XQUERY_MODULES,
        &super::xml::XML,
    ];
    json.into_iter().chain(xml).chain(plugins()).chain(last()).chain(closing()).chain(grouping()).chain(newest())
}

/// The areas run after `last`, in order, in a list of their own as `last` holds no more.
fn closing() -> [&'static [Mutation]; 45] {
    [
        &parameter_defaults::PARAMETER_DEFAULTS,
        &call_modes::CALL_MODES,
        &exports::EXPORTS,
        &super::transport::TRANSPORT,
        &super::homes::HOMES,
        &parallel::PARALLEL,
        &client_sync::CLIENT_SYNC,
        &decode::DECODE,
        &declared_types::DECLARED_TYPES,
        &batches::BATCHES,
        &late::LATE,
        &group_table::GROUP_TABLE,
        &text_lanes::TEXT_LANES,
        &join_table::JOIN_TABLE,
        &join_build::JOIN_BUILD,
        &xxhash::XXHASH,
        &semi_joins::SEMI_JOINS,
        &grouped_parts::GROUPED_PARTS,
        &pair_top::PAIR_TOP,
        &placed_rows::PLACED_ROWS,
        &first_groups::FIRST_GROUPS,
        &like_pieces::LIKE_PIECES,
        &like_coded::LIKE_CODED,
        &like_entries::LIKE_ENTRIES,
        &unread_texts::UNREAD_TEXTS,
        &outer_steps::OUTER_STEPS,
        &mark_joins::MARK_JOINS,
        &skipping::SKIPPING,
        &undo_memory::UNDO_MEMORY,
        &own_copies::OWN_COPIES,
        &shared_lines::SHARED_LINES,
        &server_lines::SERVER_LINES,
        &kernels::KERNELS,
        &compiled::COMPILED,
        &hot_rows::HOT_ROWS,
        &debugger::DEBUGGER,
        &morsel_memory::MORSEL_MEMORY,
        &copy_columns::COPY_COLUMNS,
        &keyed_loads::KEYED_LOADS,
        &narrowed_windows::NARROWED_WINDOWS,
        &spilled_joins::SPILLED_JOINS,
        &vetted::VETTED,
        &narrow_totals::NARROW_TOTALS,
        &alike_runs::ALIKE_RUNS,
        &coded_hashes::CODED_HASHES,
    ]
}

/// The newer areas, in order, in a list of their own as `closing` holds no more.
fn grouping() -> [&'static [Mutation]; 43] {
    [
        &wide_parts::WIDE_PARTS,
        &lane_runs::LANE_RUNS,
        &counted_groups::COUNTED_GROUPS,
        &sub_part_order::SUB_PART_ORDER,
        &handed_runs::HANDED_RUNS,
        &group_tables::GROUP_TABLES,
        &split_pairs::SPLIT_PAIRS,
        &allocator::ALLOCATOR,
        &shared_chunks::SHARED_CHUNKS,
        &found_tail::FOUND_TAIL,
        &reopened::REOPENED,
        &in_place::IN_PLACE,
        &liveness::LIVENESS,
        &durable::DURABLE,
        &links::LINKS,
        &hand_over::HAND_OVER,
        &logins::LOGINS,
        &similar::SIMILAR,
        &release_fixes::RELEASE_FIXES,
        &fragments::FRAGMENTS,
        &index_cuts::INDEX_CUTS,
        &spread_parts::SPREAD_PARTS,
        &mended_lookups::MENDED_LOOKUPS,
        &parallel_builds::PARALLEL_BUILDS,
        &trained_builds::TRAINED_BUILDS,
        &cut_hash_rtree::CUT_HASH_RTREE,
        &open_time::OPEN_TIME,
        &super::counters::COUNTERS,
        &super::metering::METERING,
        &super::progress::PROGRESS,
        &exact_waits::EXACT_WAITS,
        &served_databases::SERVED_DATABASES,
        &ivf_logged::IVF_LOGGED,
        &graph_linked::GRAPH_LINKED,
        &icons::ICONS,
        &fulltext_cuts::FULLTEXT_CUTS,
        &graph_json_xml_cuts::GRAPH_JSON_XML_CUTS,
        &lateral_steps::LATERAL_STEPS,
        &scan_cuts::SCAN_CUTS,
        &xml_runs::XML_RUNS,
        &histories::HISTORIES,
        &histories::CLUSTER,
        &stalls::STALLS,
    ]
}

/// The newest areas, in order, in a list of their own as `grouping` holds no more.
fn newest() -> [&'static [Mutation]; 21] {
    [
        &member_tls::MEMBER_TLS,
        &live_sizes::LIVE_SIZES,
        &memory_limit::MEMORY_LIMIT,
        &capabilities::CAPABILITIES,
        &client_memory::CLIENT_MEMORY,
        &formats::FORMATS,
        &long_values::LONG_VALUES,
        &walk_shares::WALK_SHARES,
        &table_activity::TABLE_ACTIVITY,
        &single_spread::SINGLE_SPREAD,
        &tls_offer::TLS_OFFER,
        &tls_default::TLS_DEFAULT,
        &super::rtree_overflow::RTREE_OVERFLOW,
        &held_frees::HELD_FREES,
        &super::replication_admin::REPLICATION_ADMIN,
        &kept_costs::KEPT_COSTS,
        &connection_ends::CONNECTION_ENDS,
        &owner_recovery::OWNER_RECOVERY,
        &super::future_privileges::FUTURE_PRIVILEGES,
        &super::member_ports::MEMBER_PORTS,
        &super::wide_future::WIDE_FUTURE,
    ]
}

/// External plug-ins' areas, in order, then the routine debugger's protocol's, then a following database's history's, the store's
/// and the retained history's, as `last` holds no more, then the measures of codes', as `second` holds no more.
fn plugins() -> [&'static [Mutation]; 14] {
    [
        &super::plugins::PLUGINS,
        &super::plugins::PACKAGES,
        &super::plugins::files::FILES,
        &super::plugins::kinds::PLUGIN_KINDS,
        &super::plugins::sdk::SDK,
        &super::plugins::hosted::HOSTED,
        &super::plugins::replication::REPLICATION_PLUGINS,
        &super::plugins::settings::SETTINGS_PLUGINS,
        &super::plugins::planner::PLANNER,
        &debugger_api::DEBUGGER_API,
        &followed_history::FOLLOWED_HISTORY,
        &stores::STORES,
        &retained::RETAINED,
        &vector_codes::VECTOR_CODES,
    ]
}

/// The last areas, in order, from graph compatibility's to those of
/// RULES.md D330 to D336.
fn last() -> [&'static [Mutation]; 48] {
    [
        &super::graph_compat::GRAPH_COMPAT,
        &super::near::NEAR,
        &super::rtree::RTREE,
        &super::spatial_regions::SPATIAL_REGIONS,
        &super::rtree_windows::RTREE_WINDOWS,
        &super::rtree_costs::RTREE_COSTS,
        &super::rtree_pack::RTREE_PACK,
        &super::rtree_joins::RTREE_JOINS,
        &super::geometry::GEOMETRY,
        &super::geometry::orientation::ORIENTATION,
        &super::geometry::cells::CELLS,
        &super::geometry::buckets::BUCKETS,
        &super::geometry::filed::FILED,
        &super::geometry::reach::REACH,
        &super::geometry::within::WITHIN,
        &budget::BUDGET,
        &super::spatial_types::SPATIAL_TYPES,
        &super::spatial_curves::SPATIAL_CURVES,
        &super::spatial_routines::SPATIAL_ROUTINES,
        &super::spatial_mutators::SPATIAL_MUTATORS,
        &super::spatial_planar::SPATIAL_PLANAR,
        &super::spatial_srs::SPATIAL_SRS,
        &super::spatial_support::SPATIAL_SUPPORT,
        &super::spatial_solids::SPATIAL_SOLIDS,
        &super::spatial_topology::SPATIAL_TOPOLOGY,
        &super::spatial_lr::SPATIAL_LR,
        &super::spatial_network::SPATIAL_NETWORK,
        &super::graph_adjacency::GRAPH_ADJACENCY,
        &super::graph_table::GRAPH_TABLE,
        &super::graph_table::joins::GRAPH_JOINS,
        &super::graph_table::indexes::GRAPH_INDEXES,
        &super::graph_table::statistics::GRAPH_STATISTICS,
        &super::graph_iterations::GRAPH_ITERATIONS,
        &super::check_rebind::CHECK_REBIND,
        &super::simple_features::SIMPLE_FEATURES,
        &super::partitioning::PARTITIONING,
        &uuid::UUID,
        &super::cli::CLI,
        &super::FILL,
        &super::ZONES,
        &super::STATS,
        &super::WAITS,
        &super::VR,
        &super::SERVER,
        &super::server::native::NATIVE,
        &super::client::CLIENT,
        &joins::JOINS,
        &super::std_gaps::STD_GAPS,
    ]
}
