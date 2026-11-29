//! \[DESIGN\] Scoped threads of a statement's call (RULES.md D55,
//! R-SAFE-5): a run of `threads`, the caller's own among them, each other
//! named `turborel-<kind>-<n>` and joined before the call returns, so none
//! lives past the work that started it. The graph algorithms run their
//! morsels on them.

use std::thread::{Builder, scope};

use crate::error::{Code, Result, SqlError};

/// The prefix of every thread's name (RULES.md D55).
const PREFIX: &str = "turborel-";

/// The results of `run` on `threads` threads, the caller's own first,
/// then those started for the call, named `turborel-<kind>-<n>` from 1,
/// in thread order.
///
/// # Errors
///
/// SQLCODE -918 if a thread cannot start, and -910 if one panicked.
pub(crate) fn on_threads<R: Send>(kind: &str, threads: usize, run: &(impl Fn() -> R + Sync)) -> Result<Vec<R>> {
    scope(|s| {
        let mut handles = Vec::with_capacity(threads.saturating_sub(1));
        for k in 1..threads {
            let started = Builder::new().name(format!("{PREFIX}{kind}-{k}")).spawn_scoped(s, run);
            handles
                .push(started.map_err(|e| SqlError::new(Code::Resources, format!("[DESIGN] a thread {PREFIX}{kind} did not start: {e}")))?);
        }
        let mut out = Vec::with_capacity(threads);
        out.push(run());
        for h in handles {
            out.push(h.join().map_err(|_| SqlError::new(Code::Api, format!("[DESIGN] a thread {PREFIX}{kind} panicked")))?);
        }
        Ok(out)
    })
}
