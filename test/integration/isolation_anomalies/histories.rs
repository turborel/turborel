//! Histories of concurrent transactions checked for the phenomena each
//! isolation level excludes [ISO/IEC 9075-2:2023 §4.43.4, Table 11]
//! (RULES.md D1885 to D1889). The checker of the test support finds every
//! anomaly planted in its toy store, and none in a store correct at each
//! level (`planted.rs`, `correct.rs`). Then Turborel itself runs the same
//! workloads at every level, in sessions interleaved statement by
//! statement, and its histories must show nothing the level excludes
//! (`engine.rs`). So must its SERIALIZABLE histories with every commit a
//! branch over ranges, through crashes (`branched.rs`), and its histories
//! over the ranges of a spanning database with a UNIQUE key and a
//! foreign key held there (`spanned.rs`).

mod branched;
mod correct;
mod engine;
mod planted;
mod spanned;
