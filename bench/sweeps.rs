//! The measurements behind tuning constants (RULES.md R-BENCH-1), each a
//! workload run with the constant at each value swept. Given `held`, it
//! runs direct range reads of growing ranges (`MOST_HELD`,
//! `bench/sweeps/held.rs`). Given `late`, sorts of an input's first rows
//! that keep a falling share of it (`LATE_SHARE`, `bench/sweeps/late.rs`).
//! Given `transfer`, chains of joins of several sizes and filters
//! (`BLOOM_ROW` and `PHASE_ROWS`, `bench/sweeps/transfer.rs`). Given
//! `ranges`, reads and writes over ranges of one process, and the batch of
//! a write to another range under delays (CLUSTER.BATCH_BYTES and
//! CLUSTER.BATCH_CHANGES, `bench/sweeps/ranges.rs`). A build
//! whose constant reads the value swept from the environment runs each
//! value, so the rates of one case compare the values. Run with `cargo
//! xtask bench`, on the harness.

#![allow(
    clippy::unwrap_used,
    clippy::as_conversions,
    clippy::arithmetic_side_effects,
    clippy::integer_division,
    clippy::indexing_slicing,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    missing_docs,
    reason = "benchmark code: a failure ends the run (RULES.md R-DEV-3)"
)]

mod harness;
#[path = "sweeps/held.rs"]
mod held;
#[path = "sweeps/late.rs"]
mod late;
#[path = "sweeps/ranges.rs"]
mod ranges;
#[path = "sweeps/transfer.rs"]
mod transfer;

use harness::Bench;
use turborel::db::Session;

fn main() {
    let asked = |word: &str| std::env::args().any(|a| a == word);
    if asked("held") {
        held::sweep(&Bench::new("sweeps-held"));
    }
    if asked("late") {
        late::sweep(&Bench::new("sweeps-late"));
    }
    if asked("ranges") {
        ranges::sweep(&Bench::new("sweeps-ranges"));
    }
    if asked("transfer") {
        transfer::sweep(&Bench::new("sweeps-transfer"));
    }
}

/// The rows of `sql`, each fetched, counted.
fn fetched(s: &Session, sql: &str) -> u64 {
    let mut cursor = s.open_cursor(sql).unwrap();
    let mut rows = 0;
    while cursor.fetch().unwrap().is_some() {
        rows += 1;
    }
    s.commit().unwrap();
    rows
}
