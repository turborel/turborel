//! \[EXTENSION\] A database spanning a cluster's ranges (RULES.md D3770 to
//! D3799). The ranges of a cluster linked by their bounds into one chain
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
//! (`span/map.rs`, RULES.md D3772), and the hybrid clock that orders the
//! commits of transactions over ranges (`span/clock.rs`, RULES.md D3779).
//! As for parts of a query (`parts.rs`), the core knows no network, and
//! the server carries what the ranges say to each other.

pub mod clock;
pub mod keys;
pub mod map;

pub use clock::Hybrid;
pub use keys::Interval;
pub use map::RangeMap;
