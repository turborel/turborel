//! How long a database closed cleanly takes to open, from the start of
//! `turboreld` to the first connection it accepts (RULES.md D1164). A
//! database of a given size is made in a directory, of row and column
//! store tables, several B-tree and hash indexes, a full-text index and
//! vector indexes, and closed cleanly. Then `turboreld` is started on it
//! again and again, its page cache let go first, and each start timed to
//! its diagnostics' first line, to its database opened, to where it
//! listens, and to a client logged in over the native protocol. The same
//! database is also opened in this process through a file system that
//! counts what each kind of file is read for, so a phase that reads more
//! as the database grows shows by name.
//!
//! The benchmarks of `bench/` are targets of the core crate, which depends
//! on nothing (RULES.md D3). So one that needs the server and the client is
//! an example of the server's crate, on the same harness (RULES.md
//! R-BENCH-1). Its steps are chosen by `TURBOREL_OPEN_STEP`.
//!
//! ```text
//! TURBOREL_OPEN_STEP=make TURBOREL_OPEN_DIR=D TURBOREL_OPEN_GB=10 \
//!     cargo run --release -p turborel-server --example open_time
//! TURBOREL_OPEN_STEP=time TURBOREL_OPEN_DIR=D TURBOREL_OPEN_SERVER=target/release/turboreld \
//!     cargo run --release -p turborel-server --example open_time
//! ```
//!
//! `make` adds rows until the directory holds `TURBOREL_OPEN_GB` GiB, or
//! until `TURBOREL_OPEN_SECONDS` pass, and closes cleanly. So a large
//! database is made by several runs, each taking on where the last
//! stopped. `time` times the starts and the open in this process. `check`
//! opens the database, recovering it if it must, and checks each index
//! against its table (`Database::index_consistency`). `all`,
//! the default, makes a database of `TURBOREL_OPEN_GB` (1 by default) in
//! the harness's directory and times it.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::as_conversions,
    clippy::arithmetic_side_effects,
    clippy::integer_division,
    clippy::indexing_slicing,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::default_numeric_fallback,
    clippy::struct_field_names,
    clippy::unwrap_in_result,
    clippy::float_arithmetic,
    clippy::modulo_arithmetic,
    clippy::print_stdout,
    missing_docs,
    reason = "benchmark code: a failure ends the run, and the figures are estimates (RULES.md R-DEV-3)"
)]

// The harness's own modules sit beside it, in `bench/harness/`.
#[path = "../../../bench/"]
mod benches {
    pub mod harness;
}
mod counted;
mod made;
mod rows;
mod started;

use std::path::PathBuf;

use benches::harness::{self, Bench};

/// The step to run: `make`, `time`, `check` or `all`.
const STEP_VAR: &str = "TURBOREL_OPEN_STEP";
/// The directory of the database.
const DIR_VAR: &str = "TURBOREL_OPEN_DIR";
/// The GiB a database is made to.
const GB_VAR: &str = "TURBOREL_OPEN_GB";
/// The seconds a run of `make` adds rows for at most.
const SECONDS_VAR: &str = "TURBOREL_OPEN_SECONDS";
/// The `turboreld` timed.
const SERVER_VAR: &str = "TURBOREL_OPEN_SERVER";
/// The size made by default, in GiB.
const DEFAULT_GB: f64 = 1.0;
/// The seconds a run of `make` adds rows for by default, none to stop it.
const DEFAULT_SECONDS: u64 = u64::MAX;

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

/// The `turboreld` beside this example's own build, unless named.
fn server() -> PathBuf {
    var(SERVER_VAR).map_or_else(
        || {
            let exe = std::env::current_exe().unwrap();
            exe.parent().and_then(|examples| examples.parent()).unwrap().join("turboreld")
        },
        PathBuf::from,
    )
}

fn main() {
    let step = var(STEP_VAR).unwrap_or_else(|| "all".into());
    let gb: f64 = var(GB_VAR).map_or(DEFAULT_GB, |g| g.parse().unwrap());
    let seconds: u64 = var(SECONDS_VAR).map_or(DEFAULT_SECONDS, |s| s.parse().unwrap());
    let bench = Bench::new("open_time");
    let dir = var(DIR_VAR).map_or_else(|| bench.path("db"), PathBuf::from);
    let target = (gb * f64::from(1u32 << 30)) as u64;
    if step == "make" || step == "all" {
        made::make(&dir, target, seconds);
    }
    if step == "check" {
        made::check(&dir);
    }
    if step == "time" || step == "all" {
        harness::note(&format!("{} holds {:.2} GiB", dir.display(), made::bytes_in(&dir) as f64 / f64::from(1u32 << 30)));
        counted::time_embedded(&bench, &dir);
        started::time_server(&bench, &dir, &server());
    }
}
