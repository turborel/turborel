//! \[EXTENSION\] A database spanning a cluster's ranges (RULES.md D3771 to
//! D3788). The ranges of a cluster linked by their bounds into one chain
//! are one database, a spanning database. Each holds the whole catalog
//! and the rows whose keys fall in its bounds. A statement is planned on
//! the node its session reached and runs there, the rows of other ranges
//! read and written through branches of its transaction on their writers,
//! and a transaction over several ranges commits by a record kept at the
//! range of the node that ran it.
//!
//! This module holds what that rests on and needs no network. A row's key
//! in the keyspace the ranges divide (`span/keys.rs`, RULES.md D3771),
//! what a node has learned of which range holds which keys
//! (`span/map.rs`, RULES.md D3772), the hybrid clock that orders the
//! commits of transactions over ranges (`span/clock.rs`, RULES.md D3779),
//! the messages of a branch (`span/wire.rs`, RULES.md D3788), and the
//! branches a transaction keeps on other ranges (`span/branches.rs`,
//! RULES.md D3773). As for parts of a query (`parts.rs`), the core knows
//! no network. The server registers a `Ranger` and carries what the
//! ranges say to each other over a `BranchLink` (`span/link.rs`).

pub mod bounds;
pub mod branches;
pub mod clock;
pub mod gate;
pub mod got;
pub mod keys;
pub mod link;
pub mod map;
pub mod pieces;
pub mod points;
pub mod queued;
pub mod remote;
pub mod saved;
pub mod wire;

pub use crate::txn::branches::shown::{TxnShown, TxnState};
pub use bounds::Bounds;
pub use clock::Hybrid;
pub use keys::Interval;
pub use link::{BranchLink, Ranger};
pub use map::RangeMap;
pub use points::Point;

/// \[EXTENSION\] A branch of a transaction over ranges prepared in a
/// database, as it lists them (`Database::prepared_branches`, RULES.md
/// D3777).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedBranch {
    /// Its name, its transaction's, the same on every range.
    pub name: Vec<u8>,
    /// Its range's hybrid clock reading as it prepared (RULES.md D3779).
    pub time: u64,
    /// Its transaction's global timestamp, once it is told to commit.
    pub global: Option<u64>,
}
