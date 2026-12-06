//! \[DESIGN\] Row storage. "The physical representation of a value is implementor-defined" [X3.135-1986 §4.2], so how rows are kept is an
//! extension point. A `StorageEngine` makes a `TableStorage` for each base table. An engine hands back rows by id, scans them, prices those
//! operations, and declares what it can do inside a transaction. No planner or executor knows which it is.
//!
//! Every method takes `&self`, because an engine guards its own state, as a thread-safe engine must. Every data method takes the
//! `TxId`. Ids and timestamps come from separate counters (RULES.md D29). `begin` hands each engine the transaction's snapshot
//! timestamp, and commit its commit timestamp. So an engine with its own concurrency control (say, multi-versioning) can show each
//! transaction what it should see.
//! Two engines of one code are built in (`engine/rows.rs`, RULES.md D31). They are "rowstore", the default, and "columnstore", which
//! freezes rows by column.

mod batch;
mod condition;
mod cost;
mod engine;
mod image;
mod kept;
pub mod lanes;
mod loading;
mod newest;
mod options;
mod region;
mod rows;
mod split;
mod table;

pub use batch::{
    BATCH_ROWS, Batch, Batches, Bools, Cell, Coded, Column, Datetimes, FIRST_BATCH_ROWS, Floats, Ints, Late, LateSource, Mask, NO_ROW,
    Nulls, Picks, Ramp, Sel, Texts, VETTED_PLACES, Vetted, VettedBatches, batches_of, bound, dictionaries, listed, mask, sel, unvetted,
};
pub use condition::{Condition, Conjunct, Conjunction, Held, Liked, Members, Threshold};
pub use cost::{DEFAULT_FETCH_COST, cost_of};
pub use engine::StorageEngine;
pub use image::{AfterImage, Patch};
pub use kept::{COLUMN_BITS, Garbage, Kept, Needed, Removal, Removed, column_bit, same, unchanged};
pub use loading::{Loaded, Loading};
pub use newest::Newest;
pub use options::{ENCODINGS, Rebuild, TableOption, chosen, encodings_of, encodings_option, needs_rebuild, option_value};
pub use region::Region;
pub(crate) use region::{keyed_envelope, merged};
pub use rows::{ColumnSizes, Counts, LobLog, Near, ROW_ID, Row, RowId, Rows, ScanOrder};
pub use rows::{EngineCounts, GroupCounts, HintCounts, Piece, Pieces, Summarized, TableSizes, located, project, row_id_of, sized_row};
pub use split::{Cuts, Split, Tally};
pub use table::{History, TableStorage};
