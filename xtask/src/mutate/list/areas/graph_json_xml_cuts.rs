//! The mutations of graph, json and XML indexes cut into parts (RULES.md
//! R-TEST-9, D1574 to D1576). A range is cut with each key in one part and
//! cuts not ascending refused. A label and a reachability index's parts
//! read their ranges alone, and an adjacency read cuts a vertex's forward
//! list. A json call's part reads only its documents of each posting
//! list, those it cannot read too. An XML part is a span of rows, each
//! row in one, keeping its rows alone, an xml_value lookup of no value
//! not cut, and its probe goes in a part,
//! refused of a pattern of no step. A JSON or XML call goes in a part as
//! what made it, its displacement, implicit timezone and namespaces with
//! it, and a query reading what a part does not carry stays home.

use super::super::{Mutation, Package};

/// The test of a json index's parts.
const JSON: &str = "index::json::tests::cut::a_json_search_is_cut_into_the_same_parts_on_either_copy";
/// The test of JSON calls made again of their bytes.
const CALLS_JSON: &str = "spread::fragment::calls::tests::json_calls_are_made_again_alike";
/// The test of XML calls made again of their bytes.
const CALLS_XML: &str = "spread::fragment::calls::tests::xml_calls_are_made_again_alike";
/// The test of what keeps a call's part home.
const CALLS_HOME: &str = "spread::fragment::calls::tests::what_a_query_reads_beside_its_text_keeps_its_part_home";
/// The test of an XML index's parts.
const XML: &str = "index::xml::tests::cuts::an_xml_search_is_cut_by_row_into_the_same_parts_on_either_copy";

/// Each mechanism of a cut taken away, which its test must then fail.
pub const GRAPH_JSON_XML_CUTS: [Mutation; 20] = [
    Mutation {
        name: "cut-part-excludes-cut",
        package: Package::Core,
        breaks: "a part ends before its cut, so a key equal to a cut is in no part",
        file: "src/index/tree_cut.rs",
        original: "let upper = lower_of(Bound::Included(cut.clone()), &last);",
        replacement: "let upper = lower_of(Bound::Excluded(cut.clone()), &last);",
        integration: &[],
        unit: &["index::tree_cut::tests::a_range_is_cut_into_parts_each_key_in_one"],
    },
    Mutation {
        name: "cut-unordered-taken",
        package: Package::Core,
        breaks: "cuts that do not ascend are taken, parts overlapping",
        file: "src/index/tree_cut.rs",
        original: "    if cuts.windows(2).any(|pair| pair.first() >= pair.last()) {",
        replacement: "    if cuts.windows(2).any(|pair| pair.first() > pair.last()) {",
        integration: &[],
        unit: &["index::tree_cut::tests::cuts_not_ascending_are_refused_and_outside_ones_give_empty_parts"],
    },
    Mutation {
        name: "labels-part-whole",
        package: Package::Core,
        breaks: "each part of a label index reads every entry",
        file: "src/index/labels.rs",
        original: "Some(parts.into_iter().map(|part| entries_within(Arc::clone(&self), part)).collect())",
        replacement: "Some(parts.into_iter().map(|_| entries_within(Arc::clone(&self), (Bound::Unbounded, Bound::Unbounded))).collect())",
        integration: &[],
        unit: &["index::labels::tests::a_read_of_every_entry_is_cut_into_the_same_parts_on_either_copy"],
    },
    Mutation {
        name: "reachability-part-whole",
        package: Package::Core,
        breaks: "each part of a reachability index reads every edge",
        file: "src/index/reachability.rs",
        original: "Some(parts.into_iter().map(|part| entries_within(Arc::clone(&self), part)).collect())",
        replacement: "Some(parts.into_iter().map(|_| entries_within(Arc::clone(&self), (Bound::Unbounded, Bound::Unbounded))).collect())",
        integration: &[],
        unit: &["index::reachability::tests::a_read_of_every_edge_is_cut_into_the_same_parts_on_either_copy"],
    },
    Mutation {
        name: "adjacency-vertex-reversed",
        package: Package::Core,
        breaks: "a vertex's list read in parts is read of the reverse entries",
        file: "src/index/adjacency/read.rs",
        original: "Plan::Vertex(vertex) => (tagged(FORWARD, &vertex), None),",
        replacement: "Plan::Vertex(vertex) => (tagged(REVERSE, &vertex), None),",
        integration: &["parts::cut_graph_json_xml::an_adjacency_read_in_parts_gives_its_rows"],
        unit: &["index::adjacency::tests::cut::an_adjacency_search_is_cut_into_the_same_parts_on_either_copy"],
    },
    Mutation {
        name: "json-postings-whole",
        package: Package::Core,
        breaks: "each part of a json call reads every posting of its terms",
        file: "src/index/json/search.rs",
        original: "let tagged = tagged_range(&posting_prefix(term), range, (low, high));",
        replacement: "let tagged = tagged_range(&posting_prefix(term), &(Bound::Unbounded, Bound::Unbounded), (low, high));",
        integration: &["parts::cut_graph_json_xml::a_json_read_in_parts_gives_its_rows"],
        unit: &[JSON],
    },
    Mutation {
        name: "json-unread-whole",
        package: Package::Core,
        breaks: "each part of a json call reads every document it cannot read",
        file: "src/index/json/search.rs",
        original: "Box::new(Union::of(vec![drive(index, &need, range), postings(index, &UNREAD, range)]))",
        replacement: "Box::new(Union::of(vec![drive(index, &need, range), postings(index, &UNREAD, &every_doc)]))",
        integration: &[],
        unit: &[JSON],
    },
    Mutation {
        name: "xml-span-overlap",
        package: Package::Core,
        breaks: "each span of rows begins at the cut before it, so a row at a cut is in two parts",
        file: "src/index/xml/cut.rs",
        original: "low = row.checked_add(1).unwrap_or(RowId::MAX);",
        replacement: "low = row;",
        integration: &[],
        unit: &["index::xml::cut::tests::rows_are_cut_into_spans_each_row_in_one", XML],
    },
    Mutation {
        name: "xml-part-unfiltered",
        package: Package::Core,
        breaks: "each part of an XML probe gives every row its lookups give",
        file: "src/index/xml/search.rs",
        original: "        if span.whole() {",
        replacement: "        if true {",
        integration: &["parts::cut_graph_json_xml::an_xml_read_in_parts_gives_its_rows"],
        unit: &[XML],
    },
    Mutation {
        name: "xml-every-unfiltered",
        package: Package::Core,
        breaks: "each part of an XML index's every entry gives every row",
        file: "src/index/xml/search.rs",
        original: "let kept = rows.filter(move |row| row.as_ref().ok().is_none_or(|row| span.holds(*row)));",
        replacement: "let kept = rows.filter(move |row| row.as_ref().ok().is_none_or(|row| span.holds(*row) || true));",
        integration: &[],
        unit: &[XML],
    },
    Mutation {
        name: "xml-value-whole-any",
        package: Package::Core,
        breaks: "every method declines to cut a probe of a lookup compared with no value, as only xml_value reads every entry of",
        file: "src/index/xml/cut.rs",
        original: "self.method == super::Method::Value && asked.lookups.iter().any(|lookup| lookup.comparisons.is_empty())",
        replacement: "asked.lookups.iter().any(|lookup| lookup.comparisons.is_empty())",
        integration: &[],
        unit: &[XML],
    },
    Mutation {
        name: "xml-probe-no-step",
        package: Package::Core,
        breaks: "a part's XML pattern of no step is read as one",
        file: "src/spread/fragment/plan/xml.rs",
        original: "    if count == 0 {",
        replacement: "    if count == usize::MAX {",
        integration: &[],
        unit: &["spread::fragment::plan::xml::tests::malformed_xml_probe_bytes_are_refused"],
    },
    Mutation {
        name: "xml-probe-home",
        package: Package::Server,
        breaks: "a part reading through an XML index stays home",
        file: "src/spread/fragment/plan/probe.rs",
        original: "                super::xml::put_xml(self.out, asked)?;",
        replacement: "                super::xml::put_xml(self.out, asked)?;\n                return None;",
        integration: &["spread::indexes::xml::xml_indexes_spread_cut_at_rows"],
        unit: &[],
    },
    Mutation {
        name: "per-call-home",
        package: Package::Core,
        breaks: "a JSON or XML call keeps its part home",
        file: "src/spread/fragment/named.rs",
        original: "            return self.per_call(&call);",
        replacement: "            return None;",
        integration: &[],
        unit: &[CALLS_JSON],
    },
    Mutation {
        name: "per-call-json-zone-dropped",
        package: Package::Core,
        breaks: "a JSON path is parsed again in UTC, not the asking session's displacement",
        file: "src/spread/fragment/calls.rs",
        original: "        put_i16(self.out, path.now.zone);",
        replacement: "        put_i16(self.out, 0);",
        integration: &[],
        unit: &[CALLS_JSON],
    },
    Mutation {
        name: "per-call-xml-timezone-dropped",
        package: Package::Core,
        breaks: "an XQuery query is evaluated in UTC, not the statement's implicit timezone",
        file: "src/spread/fragment/calls.rs",
        original: "        put_i16(self.out, evaluation.timezone);",
        replacement: "        put_i16(self.out, 0);",
        integration: &[],
        unit: &[CALLS_XML],
    },
    Mutation {
        name: "per-call-default-namespace-dropped",
        package: Package::Core,
        breaks: "a query's default namespace is not carried",
        file: "src/spread/fragment/calls.rs",
        original: "        self.flag(source.default_element.is_some());",
        replacement: "        self.flag(false);",
        integration: &[],
        unit: &[CALLS_XML],
    },
    Mutation {
        name: "per-call-static-typing-carried",
        package: Package::Core,
        breaks: "a query statically typed goes, compiled untyped on the member",
        file: "src/spread/fragment/calls.rs",
        original: "    !source.static_typing && !query.validates()",
        replacement: "    !query.validates()",
        integration: &[],
        unit: &[CALLS_HOME],
    },
    Mutation {
        name: "per-call-validating-carried",
        package: Package::Core,
        breaks: "a query that validates goes, its schemas not carried",
        file: "src/spread/fragment/calls.rs",
        original: "    !source.static_typing && !query.validates() && query.imports()",
        replacement: "    !source.static_typing && query.imports()",
        integration: &[],
        unit: &[CALLS_HOME],
    },
    Mutation {
        name: "per-call-registered-functions-carried",
        package: Package::Core,
        breaks: "a query of a library of registered functions goes",
        file: "src/spread/fragment/calls.rs",
        original: "query.modules().is_empty() && built_in_alone",
        replacement: "query.modules().is_empty()",
        integration: &[],
        unit: &[CALLS_HOME],
    },
];
