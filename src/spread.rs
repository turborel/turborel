//! \[DESIGN\] A query's parallel parts spread across the members of a
//! replica group (RULES.md D1507 to D1510). A part is sent to a member as
//! a fragment, its pipeline in bytes with the cuts of its morsels, so the
//! member reads the same rows of each morsel as the node that cut them
//! (`spread/fragment.rs`).

pub mod fragment;
