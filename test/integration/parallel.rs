//! \[DESIGN\] Work run in parallel by morsels on the database's workers
//! that is not a query's read. The queries read in parts are tested in
//! `parts`.

pub(crate) mod builds;
