//! The mutations of a group's header read for some columns (RULES.md
//! R-TEST-9, D3855) cover every column's imprint edges decoded whatever
//! the columns asked for, and every column's sketch decoded so.

use super::super::{Mutation, Package};

/// Mechanisms of headers read for some columns whose removal must fail their tests.
pub const HEADER_READS: [Mutation; 2] = [
    Mutation {
        name: "header-edges-of-every-column",
        package: Package::Core,
        breaks: "a header read for one column decodes and holds every column's imprint edges, so wide tables' headers outgrow the cache",
        file: "src/engine/columns/group/header.rs",
        original: "r.edges(t, wants(c))",
        replacement: "r.edges(t, true)",
        integration: &[],
        unit: &["engine::columns::group::tests::wanted::headers_read_for_some_columns_hold_their_edges_alone"],
    },
    Mutation {
        name: "header-sketches-of-every-column",
        package: Package::Core,
        breaks: "a header read for one column decodes and holds every column's sketch",
        file: "src/engine/columns/group/header.rs",
        original: "r.sketch(t, wants(c))",
        replacement: "r.sketch(t, true)",
        integration: &[],
        unit: &["engine::columns::sketch::tests::groups_keep_sketches_of_texts_coded_by_symbols"],
    },
];
