//! The mutations of an index scan cut only of a probe its method cuts
//! (RULES.md R-TEST-9, D1570). EXPLAIN names, and the planner makes a part
//! of, a scan only of a probe its method's test says it cuts, and each
//! method's test is the one its cuts and its ranges make, of a B-link, a
//! hash, an R-tree, a full-text, a label, an adjacency, a json, an XML and
//! a hybrid index.

use super::super::{Mutation, Package};

/// The test of the cut a part's line names.
const NAMED: &str = "physical::shown::cuts::tests::a_part_names_the_cut_of_a_probe_its_method_cuts_alone";
/// The test of the scans a part reads.
const STREAM: &str = "physical::parallel::tests::a_scan_is_a_stream_only_of_a_probe_its_method_cuts";
/// The test of an XML read in parts through SQL.
const XML_SQL: &str = "parts::cut_graph_json_xml::an_xml_read_in_parts_gives_its_rows";

/// Each mechanism of a cut decided by the probe taken away, which its test
/// must then fail.
pub const SCAN_CUTS: [Mutation; 13] = [
    Mutation {
        name: "scan-cut-of-method-alone",
        package: Package::Core,
        breaks: "a scan is taken as cut by its method alone, whatever its probe, so EXPLAIN names a cut the read never makes",
        file: "src/index/names.rs",
        original: "cuts(probe).then_some(order)",
        replacement: "Some(order)",
        integration: &[XML_SQL],
        unit: &[NAMED, STREAM, "index::xml::tests::cuts::an_xml_index_cuts_each_kind_of_probe_as_its_method_says"],
    },
    Mutation {
        name: "scan-stream-of-any-probe",
        package: Package::Core,
        breaks: "every index scan is made a part's stream, one its index never cuts giving way to the serial read",
        file: "src/physical/parallel.rs",
        original: "return (runs.is_empty() && crate::index::scan_cut_order(method, probe).is_some()).then(|| rows_of(*est));",
        replacement: "return runs.is_empty().then(|| rows_of(*est));",
        integration: &[XML_SQL],
        unit: &[STREAM],
    },
    Mutation {
        name: "scan-named-of-every-entry",
        package: Package::Core,
        breaks: "a part's line names the cut a scan of every entry would have, not its own probe's",
        file: "src/physical/shown/cuts.rs",
        original: "crate::index::scan_cut_order(method, probe), false)",
        replacement: "crate::index::scan_cut_order(method, &crate::index::Probe::All), false)",
        integration: &[XML_SQL],
        unit: &[NAMED],
    },
    Mutation {
        name: "btree-cut-of-a-call",
        package: Package::Core,
        breaks: "a B-link's method says it cuts a call and an XML query, which no range of its keys answers",
        file: "src/index/blink.rs",
        original: "        Probe::Predicate { .. } | Probe::Xml(_) => false,\n    }\n}",
        replacement: "        Probe::Predicate { .. } | Probe::Xml(_) => true,\n    }\n}",
        integration: &[],
        unit: &["index::blink::tests::cut::a_b_link_index_cuts_each_kind_of_probe_as_its_method_says", NAMED],
    },
    Mutation {
        name: "hash-cut-of-a-call",
        package: Package::Core,
        breaks: "a hash index cuts a function's call, which it answers none of",
        file: "src/index/hash/cut.rs",
        original: "        Probe::Predicate { .. } => false,",
        replacement: "        Probe::Predicate { .. } => true,",
        integration: &[],
        unit: &["index::hash::tests::cut::a_hash_index_cuts_each_kind_of_probe_as_its_method_says"],
    },
    Mutation {
        name: "rtree-cut-of-a-numeric-call",
        package: Package::Core,
        breaks: "an R-tree of numeric keys cuts a function's call, which its search refuses",
        file: "src/index/rtree/cut.rs",
        original: "geometry || !matches!(probe, Probe::Predicate { .. })",
        replacement: "geometry || !matches!(probe, Probe::Xml(_))",
        integration: &[],
        unit: &["index::rtree::tests::cut::an_r_tree_cuts_a_probe_by_each_condition"],
    },
    Mutation {
        name: "fulltext-cut-of-an-xml-query",
        package: Package::Core,
        breaks: "a full-text index's method says it cuts an XML query, which its cuts refuse",
        file: "src/index/fulltext/cut.rs",
        original: "Probe::Columns(_) | Probe::Compare { .. } | Probe::Prefix { .. } | Probe::Range { .. } | Probe::Xml(_) => false,",
        replacement: "Probe::Columns(_) | Probe::Compare { .. } | Probe::Prefix { .. } | Probe::Range { .. } => false, Probe::Xml(_) => true,",
        integration: &[],
        unit: &["index::fulltext::tests::cut::a_full_text_index_cuts_each_kind_of_probe_as_its_method_says"],
    },
    Mutation {
        name: "labels-cut-nothing",
        package: Package::Core,
        breaks: "a label or reachability index cuts no probe, every entry among them",
        file: "src/index/tree_cut.rs",
        original: "        Probe::All => true,",
        replacement: "        Probe::All => false,",
        integration: &[],
        unit: &["index::labels::tests::a_label_index_cuts_each_kind_of_probe_as_its_method_says"],
    },
    Mutation {
        name: "adjacency-cut-of-any-operator",
        package: Package::Core,
        breaks: "an adjacency index cuts a comparison of its first columns by any operator, which it answers by equality alone",
        file: "src/index/adjacency/read.rs",
        original: "=> *op == CompOp::Eq,",
        replacement: "=> true,",
        integration: &[],
        unit: &["index::adjacency::tests::cut::an_adjacency_probe_is_cut_by_its_operator"],
    },
    Mutation {
        name: "json-cut-of-any-call",
        package: Package::Core,
        breaks: "a json index cuts a call of any function, not those it answers alone",
        file: "src/index/json/cut.rs",
        original: "matches!(probe, Probe::All) || call(probe)",
        replacement: "matches!(probe, Probe::All) || matches!(probe, Probe::Predicate { .. })",
        integration: &[],
        unit: &["index::json::tests::cut::a_json_probe_is_cut_by_each_condition"],
    },
    Mutation {
        name: "xml-value-whole-cut",
        package: Package::Core,
        breaks: "an xml_value lookup of no value is said to be cut, though each part would read every entry",
        file: "src/index/xml/cut.rs",
        original: "cut_kind(probe) && !reads_whole(method, probe)",
        replacement: "cut_kind(probe)",
        integration: &[XML_SQL],
        unit: &["index::xml::tests::cuts::an_xml_probe_is_cut_by_each_condition"],
    },
    Mutation {
        name: "xml-parts-of-any-probe",
        package: Package::Core,
        breaks: "an XML index's search is cut at cuts of a probe its method does not cut",
        file: "src/index/xml/cut.rs",
        original: "        if !cut_probe(self.method, probe) {\n            return None;\n        }\n        let spans",
        replacement: "        if !matches!(probe, Probe::All | Probe::Xml(_)) {\n            return None;\n        }\n        let spans",
        integration: &[],
        unit: &["index::xml::tests::cuts::an_xml_index_cuts_each_kind_of_probe_as_its_method_says"],
    },
    Mutation {
        name: "hybrid-cut-of-its-vector",
        package: Package::Core,
        breaks: "a hybrid index cuts a call of its vector column, which only its text part's call is cut as",
        file: "src/index/vector/hybrid/index.rs",
        original: "predicate.column == TEXT && crate::index::fulltext::cut_probe(probe)",
        replacement: "crate::index::fulltext::cut_probe(probe)",
        integration: &[],
        unit: &["index::vector::hybrid::tests::cut::a_hybrid_probe_is_cut_by_each_condition"],
    },
];
