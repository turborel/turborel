//! Integration tests of `turboreld`. They cover its command line, and the
//! program run as a process, its clients connecting over loopback TCP or a
//! Unix socket (on Windows, a named pipe). There is one test binary
//! (RULES.md D5), one module per area. Every test traces to its
//! requirements with a `/// Verifies:` line.
//!
//! A panic is how a test reports failure, so test code may unwrap, index and
//! panic (RULES.md R-ERR-1 applies to production code only).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_in_result,
    clippy::panic_in_result_fn,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::too_many_lines,
    missing_docs,
    reason = "test code: a panic is a test failure (RULES.md R-TEST-4)"
)]
#![allow(
    clippy::default_numeric_fallback,
    clippy::shadow_unrelated,
    clippy::wildcard_enum_match_arm,
    clippy::cognitive_complexity,
    reason = "test code: literal fixtures, rebinding a session after drop, plug-in fixtures that \
              handle one variant, and flat lists of assertions (RULES.md R-TEST-4)"
)]

mod backup;
// The files a process holds open are listed in Linux's /proc alone.
#[cfg(target_os = "linux")]
mod closed;
mod cluster;
mod config_file;
// Control groups of version 2 are Linux's.
#[cfg(target_os = "linux")]
mod contained;
mod databases;
mod first_member;
mod geometry;
mod grouped;
mod held;
// The icon is linked into the program on Windows alone (RULES.md D1601).
#[cfg(windows)]
mod icon;
mod journal;
mod keys;
// SIGHUP is Unix's.
#[cfg(unix)]
mod member_hangup;
mod node_settings;
mod node_tls;
// A shell's ulimit lowers the soft limit the program starts under, and
// Linux's hard limit is the one the tests know (RULES.md D3708).
#[cfg(target_os = "linux")]
mod open_files;
// The machine's memory is read on Linux and macOS alone (RULES.md D3700).
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod opening_pool;
mod password_file;
// SIGHUP is Unix's.
#[cfg(unix)]
mod pinned;
mod program;
mod recovered;
mod recovery_outcome;
mod replication;
mod subcommands;
mod taken_out;
// SIGHUP is Unix's.
#[cfg(unix)]
mod targets;
mod users;
// Three servers loaded on one machine and killed whole, two rounds, which
// the slower hosted runners of the other platforms do not finish in time.
#[cfg(target_os = "linux")]
mod whole_kill;
