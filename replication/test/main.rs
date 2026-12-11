//! Integration tests of replication (RULES.md D57), through the crate's
//! public API and the fixtures of `turborel-test-support`. One test binary
//! (RULES.md D5), one module per area. Every test traces to its
//! requirements with a `/// Verifies:` line.
//!
//! A panic is how a test reports failure, so test code may unwrap, index and
//! panic (RULES.md R-ERR-1 applies to production code only).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    missing_docs,
    reason = "test code: a panic is a test failure (RULES.md R-TEST-4)"
)]

mod common;

mod asking;
mod capped;
mod cluster;
mod contract;
mod databases;
mod disk_full;
mod doubt;
mod driver;
mod dropped_sends;
mod durable;
mod engines;
mod frames;
mod grouped;
mod hand_over;
mod installing;
mod killed;
mod lease;
mod leaving;
mod limits;
mod liveness;
mod log;
mod normal;
mod parted;
mod parting;
mod plugged;
mod processes;
mod reconfigure;
mod recovery;
mod rejoin;
mod restart;
mod retention;
mod seeded;
mod service;
mod simulation;
mod stale;
mod stalls;
mod statement_log;
mod storage_bounds;
mod stuck;
mod transfer;
mod transfer_frames;
mod transfer_room;
mod unfinished;
mod view_change;
mod view_change_memory;
mod whole_group;
