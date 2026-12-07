//! Integration tests of the server. Clients connect to a server over
//! loopback TCP or a Unix socket (on Windows, a named pipe), through the
//! public APIs of the server and client crates only. There is one test
//! binary (RULES.md D5), and one module per area. Every test traces to
//! its requirements with a `/// Verifies:` line.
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

mod common;

mod activity;
mod agents;
mod authentication;
mod certificate_cutoff;
mod certificates;
mod client;
mod closing;
mod completions;
mod composite;
mod connections;
mod copying;
mod cutoff_replicated;
mod databases;
mod debugged;
mod debugging;
mod declared;
mod default_roles;
mod diagnostics;
mod ended_cursors;
mod ending;
mod exports;
mod future_privileges_replicated;
mod grouped;
mod handing;
mod held;
mod held_syncs;
mod homes;
mod host_plugins;
mod imported;
mod imports;
mod json;
mod lobs;
mod locked_waits;
mod logins;
mod made_anew;
mod member_certificates;
mod member_ports;
mod memory_limit;
mod modes;
mod moved;
mod negotiated;
mod numbers;
mod offered;
mod operator_replicated;
mod owner_recovery_replicated;
mod parted;
mod passwords;
mod prepared;
mod progress;
mod ranges;
mod recovered_memory;
mod reopened;
mod replicated_roles;
mod replication;
mod replication_admin;
mod savepoints;
mod scram;
mod scrolled;
mod settings;
mod shown;
mod sign_in;
mod sign_in_replicated;
mod slow_links;
mod spread;
mod stack;
#[cfg(unix)]
mod starved;
mod statements;
mod synced_commits;
mod targets;
mod timeouts;
mod tls;
mod transport;
mod user_admin;
mod user_admin_replicated;
mod user_limits;
mod uuids;
mod waiting;
mod xml;
