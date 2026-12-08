//! The mutations of a range made new joining its chain's catalog
//! (RULES.md R-TEST-9, D4240 to D4242). The peer left out of a
//! definition's walk, a range yet to take a catalog running a definition,
//! the source's peer logged no more, the catalogs compared no more at
//! the cutover or as a hand-off is run again, and a catalog held taken
//! again, each broken.

use super::super::{Mutation, Package};

/// The test of a definition made while keys move.
const REACHES: &str = "replicated_state::branches::handed::joined::a_definition_made_while_keys_move_reaches_the_range_made_new";
/// The test of a range named peer before it took a catalog.
const NAMED: &str = "replicated_state::branches::handed::joined::a_range_named_peer_before_it_took_a_catalog_runs_no_definition";
/// The test of a range made new holding another catalog.
const OTHER: &str = "replicated_state::branches::handed::joined::a_range_made_new_holding_another_catalog_takes_no_keys";
/// The test of a catalog changed before the cutover.
const CUTOVER: &str = "replicated_state::branches::handed::joined::a_catalog_changed_before_the_cutover_undoes_the_hand_off";
/// The test of a catalog taken again.
const AGAIN: &str = "replicated_state::branches::handed::joined::a_range_takes_a_catalog_it_holds_already_as_done";

/// Each mechanism of a range joining its chain's catalog taken away,
/// which its tests must then fail.
pub const JOINED_RANGES: [Mutation; 6] = [
    Mutation {
        name: "joined-peer-unwalked",
        package: Package::Core,
        breaks: "a definition's walk leaves out the peers ranges name, so a range made new misses definitions made while keys move to it",
        file: "src/db/rollback/branch/defining.rs",
        original: "            next.extend([lower, higher, peer]);\n",
        replacement: "            next.extend([lower, higher]);\n",
        integration: &[REACHES],
        unit: &[],
    },
    Mutation {
        name: "joined-own-peer-unseeded",
        package: Package::Core,
        breaks: "the node running a definition starts its walk without its own range's peer, so the range made new is not reached",
        file: "src/db/rollback/branch/defining.rs",
        original: "        let chain = (own.range, [own.below, own.above, own.peer]);\n",
        replacement: "        let chain = (own.range, [own.below, own.above, 0]);\n",
        integration: &[REACHES],
        unit: &[],
    },
    Mutation {
        name: "joined-unadopted-runs",
        package: Package::Core,
        breaks: "a range named peer before it took a catalog runs a definition, which its empty catalog refuses, so the chain's definitions fail",
        file: "src/db/rollback/branch/served/defined.rs",
        original: "            if bounds.is_none() && st.catalog.tables().is_empty() {\n",
        replacement: "            if false {\n",
        integration: &[NAMED],
        unit: &[],
    },
    Mutation {
        name: "joined-cutover-unchecked",
        package: Package::Core,
        breaks: "the cutover compares no catalogs, so keys move to a range whose catalog is not the chain's",
        file: "src/db/rollback/branch/handing.rs",
        original: "        self.holds_our_catalog((plan.target.range, control), Code::Conflict, \"so the hand-off is undone\")?;\n",
        replacement: "",
        integration: &[CUTOVER],
        unit: &[],
    },
    Mutation {
        name: "joined-rerun-unchecked",
        package: Package::Core,
        breaks: "a hand-off run again to a range made incoming before compares no catalogs there, so it fails at the cutover with 40001 as if it might pass if run again",
        file: "src/db/rollback/branch/handing.rs",
        original: "        if made && theirs.is_some() {\n",
        replacement: "        if false {\n",
        integration: &[OTHER],
        unit: &[],
    },
    Mutation {
        name: "joined-held-taken-again",
        package: Package::Core,
        breaks: "a range told to take the catalog it holds is refused, so a hand-off cut short between the catalog and the incoming bounds is never ended",
        file: "src/db/rollback/branch/ranged.rs",
        original: "        if self.catalog_fingerprint()? == taken {\n",
        replacement: "        if false {\n",
        integration: &[AGAIN],
        unit: &[],
    },
];
