//! The mutations of a part sent to another member (RULES.md R-TEST-9)
//! cover, of D1507, a table of another generation refused; of D1508, a
//! morsel's ids up to its cut and not including it, a group that straddles
//! a cut clipped to the morsel's ids, cuts that do not ascend refused, a
//! branch cut by its own cuts, and a part of more cuts than branches given
//! back; of D1509, a plug-in's function, a function not deterministic, a
//! temporary table and a large object held elsewhere kept home; and of
//! D1510, a join's built operand listed before those of its probing side.

use super::super::{Mutation, Package};

/// The file of a row store split at cuts.
const AT: &str = "src/engine/rows/split/at.rs";

/// The file of the functions, collations and values a part names.
const NAMED: &str = "src/spread/fragment/named.rs";

/// The file of a pipeline cut where it is told.
const CUT: &str = "src/exec/parallel/cut.rs";

/// The test of groups clipped at cuts.
const CLIPS: &str = "engine::rows::frozen::tests::cut::a_split_at_cuts_clips_the_groups_that_straddle_them";

/// The test of what keeps a part home.
const HOME: &str = "spread::fragment::tests::what_a_member_cannot_run_alone_keeps_the_part_home";

pub const FRAGMENTS: [Mutation; 11] = [
    Mutation {
        name: "cut-end-included",
        package: Package::Core,
        breaks: "a morsel reads its ids up to its cut, not including it (D1508)",
        file: AT,
        original: "    id >= first && end.is_none_or(|end| id < end)",
        replacement: "    id >= first && end.is_none_or(|end| id <= end)",
        integration: &[],
        unit: &[CLIPS],
    },
    Mutation {
        name: "cut-straddling-unclipped",
        package: Package::Core,
        breaks: "a group that straddles a cut gives by batch only the rows of the morsel's ids (D1508)",
        file: "src/engine/rows/frozen/batches.rs",
        original: "        let clip = self.clip.filter(|_| self.straddles);",
        replacement: "        let clip = self.clip.filter(|_| self.straddles && false);",
        integration: &[],
        unit: &[CLIPS],
    },
    Mutation {
        name: "cut-equal-allowed",
        package: Package::Core,
        breaks: "cuts that do not ascend cut nothing (D1508)",
        file: AT,
        original: "        let past = cut > last;",
        replacement: "        let past = cut >= last;",
        integration: &[],
        unit: &["engine::rows::frozen::tests::cut::a_split_at_refuses_cuts_out_of_order"],
    },
    Mutation {
        name: "cut-branch-first-cuts",
        package: Package::Core,
        breaks: "each branch of a pipeline is cut by its own cuts (D1508)",
        file: CUT,
        original: "        let Some(Cuts::Rows(ids)) = cuts.get(n) else { return None };",
        replacement: "        let Some(Cuts::Rows(ids)) = cuts.first() else { return None };",
        integration: &[],
        unit: &["exec::parallel::cut::tests::union_all_gives_each_morsel_alike"],
    },
    Mutation {
        name: "cut-count-unchecked",
        package: Package::Core,
        breaks: "a part of cuts not as many as its branches gives way (D1508)",
        file: CUT,
        original: "        if pipeline.passes.is_some() || pipeline.branches.len() != cuts.len() {",
        replacement: "        if pipeline.passes.is_some() {",
        integration: &[],
        unit: &["exec::parallel::cut::tests::a_pipeline_gives_way_where_a_cut_cannot_be_honoured"],
    },
    Mutation {
        name: "fragment-generation-unchecked",
        package: Package::Core,
        breaks: "a part that reads a table of another generation is refused (D1507)",
        file: "src/spread/fragment.rs",
        original: "    if table.generation != read.generation || degree != Some(read.degree) {",
        replacement: "    if degree != Some(read.degree) {",
        integration: &[],
        unit: &["spread::fragment::tests::a_table_changed_refuses_the_part"],
    },
    Mutation {
        name: "fragment-plugin-function-sent",
        package: Package::Core,
        breaks: "a function a plug-in registered keeps its part home (D1509)",
        file: NAMED,
        original: "        if self.db.functions.is_plugin(name) || !(f.0.deterministic() || f.0.ranks()) {",
        replacement: "        if !(f.0.deterministic() || f.0.ranks()) {",
        integration: &[],
        unit: &[HOME],
    },
    Mutation {
        name: "fragment-chance-function-sent",
        package: Package::Core,
        breaks: "a function not deterministic keeps its part home (D1509)",
        file: NAMED,
        original: "        if self.db.functions.is_plugin(name) || !(f.0.deterministic() || f.0.ranks()) {",
        replacement: "        if self.db.functions.is_plugin(name) {",
        integration: &[],
        unit: &[HOME],
    },
    Mutation {
        name: "fragment-temporary-sent",
        package: Package::Core,
        breaks: "a temporary table keeps its part home (D1509)",
        file: "src/spread/fragment/plan.rs",
        original: "        if table.temporary.is_some() || !logged {",
        replacement: "        if false && !logged {",
        integration: &[],
        unit: &[HOME],
    },
    Mutation {
        name: "fragment-lob-reference-sent",
        package: Package::Core,
        breaks: "a large object held elsewhere keeps its part home (D1509)",
        file: NAMED,
        original: "        Value::Lob(lob) => lob.inline().is_some(),",
        replacement: "        Value::Lob(lob) => lob.inline().is_some() || true,",
        integration: &[],
        unit: &[HOME],
    },
    Mutation {
        name: "fragment-built-probing-first",
        package: Package::Core,
        breaks: "a join's built operand is listed before those of its probing side (D1510)",
        file: "src/spread/fragment/built.rs",
        original: "        out.push(right);\n        gathered(left, out, deeper);",
        replacement: "        gathered(left, out, deeper);\n        out.push(right);",
        integration: &[],
        unit: &["spread::fragment::tests::built_operands_are_broadcast_in_order"],
    },
];
