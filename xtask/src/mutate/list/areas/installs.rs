//! The mutations of a replica's install and its openings in place
//! (RULES.md R-TEST-9, D3620 to D3624). A database opened again in place
//! without its catalog is made anew; a directory marked made again is
//! refused all the same; clearing the state files marks nothing; a fetch
//! begins while an install runs; the fetch asked meanwhile never begins;
//! the driver, or the database, installs an export not whole; an export
//! refused is never fetched again, or let go untold; an export behind the
//! journal is served, or its refusal told at every request; and a
//! delivery to a database behind the window fails while it fetches.

use super::super::{Mutation, Package};

/// The driver's part in a state transfer.
const DRIVER: &str = "replication/src/driver/transfer.rs";
/// The catalog and log a directory holds, found or made.
const FOUND: &str = "src/db/files/found.rs";
/// An install of an export.
const IMPORT: &str = "src/db/standby/import.rs";

/// Each mechanism taken away, which its test must then fail.
pub const INSTALLS: [Mutation; 12] = [
    Mutation {
        name: "in-place-made-anew",
        package: Package::Replication,
        breaks: "a database opened again in place without its catalog is made anew over its log, so it serves and hands out an empty state",
        file: FOUND,
        original: "        if self.opening()?.is_some_and(|first| first.in_place(place.dir)) {",
        replacement: "        if self.opening()?.is_none() {",
        integration: &["installing::a_database_opened_again_in_place_without_its_catalog_is_refused"],
        unit: &[],
    },
    Mutation {
        name: "remade-refused",
        package: Package::Replication,
        breaks: "a directory marked made again is refused as one with no catalog, so a replica whose install failed is stuck for good",
        file: FOUND,
        original: "        if remade::marked(&**place.fs, place.dir)? {\n            return Ok(None);",
        replacement: "        if false {\n            return Ok(None);",
        integration: &[
            "installing::a_database_opened_again_in_place_without_its_catalog_is_refused",
            "installing::an_install_that_fails_once_begun_leaves_a_directory_made_anew",
        ],
        unit: &[],
    },
    Mutation {
        name: "cleared-unmarked",
        package: Package::Replication,
        breaks: "an install's state files go with no mark, so its failure leaves a directory refused for good",
        file: IMPORT,
        original: "    mark_remade(fs, dir, id)?;\n",
        replacement: "",
        integration: &["installing::an_install_that_fails_once_begun_leaves_a_directory_made_anew"],
        unit: &[],
    },
    Mutation {
        name: "fetch-during-install",
        package: Package::Replication,
        breaks: "a fetch the consensus asks while an install runs begins at once and clears the staging the install reads",
        file: DRIVER,
        original: "        if self.installs.running {",
        replacement: "        if false {",
        integration: &["installing::a_fetch_asked_while_an_install_runs_begins_once_it_ends"],
        unit: &[],
    },
    Mutation {
        name: "asked-fetch-forgotten",
        package: Package::Replication,
        breaks: "the fetch the consensus asked while an install ran never begins",
        file: DRIVER,
        original: "            Some(asked) => core.fetch_from(asked),",
        replacement: "            Some(_) => Ok(()),",
        integration: &["installing::a_fetch_asked_while_an_install_runs_begins_once_it_ends"],
        unit: &[],
    },
    Mutation {
        name: "driver-installs-unchecked",
        package: Package::Replication,
        breaks: "the driver tells the consensus of an export not whole and installs it, so the install fails and halts the replica",
        file: DRIVER,
        original: "let checked = check_whole(&mut *fetched).and_then(|()| records_of(&mut *fetched));",
        replacement: "let checked = records_of(&mut *fetched);",
        integration: &["installing::an_export_not_whole_is_fetched_again_and_nothing_of_the_database_goes"],
        unit: &[],
    },
    Mutation {
        name: "import-unchecked",
        package: Package::Replication,
        breaks: "a database installs an export not whole, its own files gone before a staged file is found missing",
        file: IMPORT,
        original: "        check_whole(&mut *source)?;\n",
        replacement: "",
        integration: &["installing::an_install_finds_its_export_whole_before_its_own_files_go"],
        unit: &[],
    },
    Mutation {
        name: "refused-never-fetched-again",
        package: Package::Replication,
        breaks: "an export refused is let go and never fetched again, so the replica waits for good",
        file: DRIVER,
        original: "            if ticks == 0 {\n                self.fetch_from(from)?;",
        replacement: "            if ticks == u64::MAX {\n                self.fetch_from(from)?;",
        integration: &["installing::an_export_not_whole_is_fetched_again_and_nothing_of_the_database_goes"],
        unit: &[],
    },
    Mutation {
        name: "not-whole-untold",
        package: Package::Replication,
        breaks: "an export fetched and refused as not whole is let go with no event, so an operator sees only a replica waiting",
        file: DRIVER,
        original: "        core.watch.refused(from, &StateRefusal::NotWhole { why: refused.msg.clone() });\n",
        replacement: "",
        integration: &["installing::an_export_not_whole_is_fetched_again_and_nothing_of_the_database_goes"],
        unit: &[],
    },
    Mutation {
        name: "behind-told-each-request",
        package: Package::Replication,
        breaks: "a refusal to serve an export behind the journal is told again at every request, one event a tick while a replica asks",
        file: DRIVER,
        original: "            if told != Some((through, first)) {",
        replacement: "            if told.is_some() || told.is_none() {",
        integration: &["installing::a_state_behind_the_journal_is_never_served"],
        unit: &[],
    },
    Mutation {
        name: "behind-served",
        package: Package::Replication,
        breaks: "an export whose records end before the journal begins is served, so a replica installs a state it can take nothing after",
        file: DRIVER,
        original: "        if let Some(through) = through.filter(|through| *through < core.first) {",
        replacement: "        if let Some(through) = through.filter(|_| false) {",
        integration: &["installing::a_state_behind_the_journal_is_never_served"],
        unit: &[],
    },
    Mutation {
        name: "delivery-behind-fails",
        package: Package::Replication,
        breaks: "a delivery to a database made anew, behind the window, fails while its state is fetched, at every start",
        file: "replication/src/driver/effects.rs",
        original: "            if core.holds < core.first && (core.fetching.is_some() || core.installs.awaited()) {",
        replacement: "            if false {",
        integration: &["installing::a_delivery_waits_for_the_state_being_fetched"],
        unit: &[],
    },
];
