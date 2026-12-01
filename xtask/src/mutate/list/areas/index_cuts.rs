//! The mutations of indexes cut into morsels (RULES.md R-TEST-9) cover, of
//! D1579, the parts of a nearest read put in order by distance, a read
//! whose parts find too few rows run alone, a read marked a part only of
//! an index that cuts it, and a nearest read written in a part's bytes; of
//! D1581, a part's first row past the cut before it, its search ended at
//! its last row and begun at its first; of D1582, a hybrid index's
//! nearest read cut as its part cuts it; of D1509, a value of a kind built
//! in and a prepared call sent in a part's bytes and a member's rows of
//! such a value read back; of D1579, a nearest read split as its part asks
//! its index; and of D137, a filter over a spatial probe deciding its call
//! taking a share of its rows.

use super::super::{Mutation, Package};

/// The file of a nearest read run in parts.
const PARTS: &str = "src/exec/parallel/nearest.rs";
/// The file of an inverted index's search.
const WAND: &str = "src/engine/sparse/wand.rs";
/// The test of an inverted index's parts.
const SPARSE: &str = "index::sparse::tests::cut::a_search_cut_by_row_holds_the_whole_and_matches_a_copy";
/// The test of nearest reads in parts through SQL.
const ALIKE: &str = "parts::nearest_parts::a_nearest_read_cut_by_row_gives_the_rows_it_gives_alone";

pub const INDEX_CUTS: [Mutation; 14] = [
    Mutation {
        name: "nearest-parts-unordered",
        package: Package::Core,
        breaks: "a nearest read's parts' rows are given as the morsels gave them, not by distance and row, so the first are not the nearest (D1579)",
        file: PARTS,
        original: "    kept.sort_by(|a, b| by_key(&a.0, &b.0));",
        replacement: "    kept.sort_by(|_, _| Ordering::Equal);",
        integration: &[ALIKE],
        unit: &[],
    },
    Mutation {
        name: "nearest-parts-never-alone",
        package: Package::Core,
        breaks: "a read whose parts find fewer rows than asked is not run alone, so it never searches wider (D1579)",
        file: PARTS,
        original: "    if read.approximate.is_some() && kept.len() < read.first {",
        replacement: "    if read.approximate.is_some() && kept.len() < read.first && false {",
        integration: &["parts::nearest_parts::a_read_its_parts_find_too_few_rows_for_is_run_alone"],
        unit: &[],
    },
    Mutation {
        name: "nearest-part-unmarked",
        package: Package::Core,
        breaks: "a nearest read is never a part, though its index cuts it (D1579)",
        file: "src/physical/parallel.rs",
        original: "        if !calm_read || read.located || read.cut.is_none() {",
        replacement: "        if !calm_read || read.located || read.cut.is_some() {",
        integration: &[ALIKE],
        unit: &[],
    },
    Mutation {
        name: "nearest-fragment-home",
        package: Package::Core,
        breaks: "a nearest read is never written in a part's bytes, so its part stays home (D1579)",
        file: "src/spread/fragment/plan.rs",
        original: "            return self.nearest(read);",
        replacement: "            return None.and(self.nearest(read));",
        integration: &[],
        unit: &["spread::fragment::tests::nearest::a_nearest_read_is_read_back"],
    },
    Mutation {
        name: "sparse-part-first-on-cut",
        package: Package::Core,
        breaks: "a part of an inverted index's search starts at the cut before it, so its row is in two parts (D1581)",
        file: "src/index/sparse/cut.rs",
        original: "Some(before) => rows.get(before)?.checked_add(1)?,",
        replacement: "Some(before) => *rows.get(before)?,",
        integration: &[],
        unit: &["index::sparse::tests::cut::a_parts_rows_and_its_boundaries", SPARSE],
    },
    Mutation {
        name: "sparse-part-past-its-last",
        package: Package::Core,
        breaks: "a part of an inverted index's search reads past its last row (D1581)",
        file: WAND,
        original: ".filter(|&(_, doc)| doc <= last)",
        replacement: ".filter(|&(_, doc)| doc <= last || true)",
        integration: &[],
        unit: &[SPARSE],
    },
    Mutation {
        name: "sparse-part-from-zero",
        package: Package::Core,
        breaks: "a part of an inverted index's search starts at its index's first row, not its own (D1581)",
        file: "src/engine/sparse/cursor.rs",
        original: "        cursor.advance(from)?;",
        replacement: "        cursor.advance(0)?;",
        integration: &[],
        unit: &[SPARSE],
    },
    Mutation {
        name: "hybrid-nearest-uncut",
        package: Package::Core,
        breaks: "a hybrid index never cuts a nearest read, though its part does (D1582)",
        file: "src/index/vector/hybrid/index.rs",
        original: "        part.nearest_cuts(&Self::of_part(query), most)",
        replacement: "        part.nearest_cuts(&Self::of_part(query), most).filter(|_| false)",
        integration: &[],
        unit: &["index::vector::hybrid::tests::cut::a_hybrid_index_cuts_as_its_part_does"],
    },
    Mutation {
        name: "fragment-built-in-kind-home",
        package: Package::Core,
        breaks: "a value of a kind built in, as a geometry, keeps its part home (D1509)",
        file: "src/spread/fragment/named.rs",
        original: "Value::Extension(e) => built_in_kinds().get(e.kind.name()).is_some(),",
        replacement: "Value::Extension(e) => built_in_kinds().get(e.kind.name()).is_some() && false,",
        integration: &[],
        unit: &["spread::fragment::tests::kinds::a_value_of_a_kind_built_in_goes"],
    },
    Mutation {
        name: "fragment-prepared-call-home",
        package: Package::Core,
        breaks: "a prepared call is never sent as the function it was prepared from, so a deciding spatial probe stays home (D1509)",
        file: "src/spread/fragment/named.rs",
        original: "        if let Some(of) = f.0.prepared_of() {",
        replacement: "        if let Some(of) = f.0.prepared_of().filter(|_| false) {",
        integration: &[],
        unit: &["spread::fragment::tests::kinds::a_spatial_probe_deciding_its_call_goes"],
    },
    Mutation {
        name: "prepared-of-nothing",
        package: Package::Core,
        breaks: "a prepared geometry call names no function it was prepared from (D1509)",
        file: "src/geometry/prepared.rs",
        original: "        Some(ScalarRef(Arc::new(self.function)))",
        replacement: "        Some(ScalarRef(Arc::new(self.function))).filter(|_| false)",
        integration: &[],
        unit: &["spread::fragment::tests::kinds::a_spatial_probe_deciding_its_call_goes"],
    },
    Mutation {
        name: "part-rows-without-kinds",
        package: Package::Core,
        breaks: "a member's rows are read among no kinds, so a geometry or a vector it gives is refused (D1509)",
        file: "src/parts/wire.rs",
        original: "Reader::received(bytes, WHAT).with_types(crate::spread::fragment::built_in_kinds());",
        replacement: "Reader::received(bytes, WHAT);",
        integration: &[],
        unit: &["parts::wire::tests::rows_of_kinds_built_in_read_back_as_written"],
    },
    Mutation {
        name: "nearest-split-unapproximated",
        package: Package::Core,
        breaks: "a nearest read's split asks its index an exact search, which an inverted index does not cut (D1579)",
        file: PARTS,
        original: "index.nearest_cuts(&cut_query(&slotted, query), most.max(1))",
        replacement: "index.nearest_cuts(&query, most.max(1))",
        integration: &[],
        unit: &["exec::parallel::nearest::tests::an_approximate_read_of_an_inverted_index_is_split"],
    },
    Mutation {
        name: "deciding-probe-filter-capped",
        package: Package::Core,
        breaks: "a filter over a spatial probe deciding its call is estimated at the probe's rows, not a share of them (D137)",
        file: "src/physical/access/guarded.rs",
        original: "let decided = probed.decided.as_ref().is_some_and(|d| d.cond.is_some());",
        replacement: "let decided = probed.decided.as_ref().is_some_and(|d| d.cond.is_some()) && false;",
        integration: &["geometry::index::estimates::a_filter_over_a_deciding_spatial_probe_keeps_a_share_of_its_rows"],
        unit: &[],
    },
];
