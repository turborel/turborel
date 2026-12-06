//! The OLTP workloads of `bench/oltp.rs`, through the native protocol. The
//! cases are the same. Each database is served by a server in this process,
//! as `turboreld` serves it. Each terminal is a connection of its own over
//! loopback TCP, so the protocol's and the network's cost is added back.
//! `TURBOREL_OLTP_MODE=embedded` runs them in this process instead, as the
//! core's bench does.
//!
//! The benchmarks of `bench/` are targets of the core crate, which depends
//! on nothing (RULES.md D3). So one that needs the server and the client is
//! an example of the server's crate, on the same harness (RULES.md
//! R-BENCH-1). It runs by `TURBOREL_OLTP_MODE=protocol cargo run --release
//! -p turborel-server --example oltp`, with the settings of
//! `bench/oltp/settings.rs`. Each database runs on the SIMD kernels, as
//! `turboreld` registers them.

#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::as_conversions,
    clippy::arithmetic_side_effects,
    clippy::integer_division,
    clippy::integer_division_remainder_used,
    clippy::indexing_slicing,
    clippy::string_slice,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    clippy::modulo_arithmetic,
    clippy::float_arithmetic,
    clippy::print_stdout,
    missing_docs,
    reason = "benchmark code: a failure ends the run, and the figures are estimates (RULES.md R-DEV-3)"
)]

// The harness's own modules sit beside it, in `bench/harness/`.
#[path = "../../../bench/"]
mod benches {
    pub mod harness;
}
#[path = "../../../bench/oltp/cases.rs"]
mod cases;
#[path = "../../../bench/oltp/client.rs"]
mod client;
#[path = "../../../bench/oltp/measure.rs"]
mod measure;
#[path = "../../../bench/oltp/orders.rs"]
mod orders;
#[path = "../../../bench/oltp/orders_load.rs"]
mod orders_load;
#[path = "../../../bench/oltp/orders_procs.rs"]
mod orders_procs;
#[path = "../../../bench/oltp/orders_procs_new.rs"]
mod orders_procs_new;
#[path = "../../../bench/oltp/orders_run.rs"]
mod orders_run;
#[path = "../../../bench/oltp/orders_schema.rs"]
mod orders_schema;
#[path = "../../../bench/oltp/random.rs"]
mod random;
#[path = "../../../bench/oltp/scripted.rs"]
mod scripted;
#[path = "../../../bench/oltp/scripted_load.rs"]
mod scripted_load;
#[path = "../../../bench/oltp/scripted_run.rs"]
mod scripted_run;
mod served;
#[path = "../../../bench/oltp/settings.rs"]
mod settings;
#[path = "../../../bench/oltp/store.rs"]
mod store;

use benches::harness;
use harness::Bench;
use settings::{Mode, Settings};

/// Registers the kernels of the widest level this processor has, as
/// `turboreld` does.
fn simd(db: &turborel::db::Database) {
    db.register_kernels(Box::new(turborel_simd::Simd::detect())).unwrap();
}

fn main() {
    let mut settings = Settings::from_env();
    settings.store.kernels = Some(simd);
    let bench = Bench::new("oltp_protocol");
    match settings.mode {
        Mode::Protocol => cases::run(&bench, &settings, &served::Protocol),
        Mode::Embedded => cases::run(&bench, &settings, &cases::Embedded),
    }
}
