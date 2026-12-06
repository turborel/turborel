//! \[DESIGN\] The server's runtime (RULES.md D42, D55), the one place its
//! threads are made. They are named `turborel-server-<n>`, so an operator's
//! tools tell them from the database's own, such as `turborel-checkpoint`.
//! `turboreld` and the tests' servers are made by it alike.
//!
//! Its I/O threads are one for every two processors the process may run
//! on as it starts (`runtime`). Its
//! blocking pool, where statements run, may grow to twice `MAX_WORKERS`.
//! Half are kept by connections that wait on a fast client or a
//! connection's home (`native/lent.rs`, `native/home.rs`), and half run
//! statements. It also has `MOST_LOGINS` for the checks of logins, and a
//! few spare. Threads are made only as they are needed. No more than
//! SERVER.WORKERS statements and SERVER.MAX_LOGINS checks run at once
//! (`limit.rs`, `logins.rs`).
//!
//! The thread writing the diagnostics' lines (`log.rs`) is made here too,
//! as `turborel-server-log`. So a sink set as the database opens, before
//! the runtime is made, has its writer.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::runtime::{Builder, Runtime};
use turborel::db::Database;

use crate::settings::{MAX_WORKERS, MOST_LOGINS};

/// \[DESIGN\] The blocking threads past `MAX_WORKERS` and `MOST_LOGINS`.
/// They run the steps of a session that are neither statements nor a
/// login's checks, such as its end, while every worker is busy. It is fixed,
/// not a setting (RULES.md D36), because it is a shape of the runtime fixed
/// as it is made.
const BLOCKING_SPARE: usize = 4;

/// The prefix of the names of the server's threads.
const LABEL: &str = "turborel-server";

/// \[DESIGN\] The thread that writes the diagnostics' lines (`log.rs`),
/// running `work`.
///
/// # Errors
///
/// The system's error if the thread cannot be made.
pub(crate) fn writer(work: impl FnOnce() + Send + 'static) -> std::io::Result<std::thread::JoinHandle<()>> {
    turborel::threads::builder(format!("{LABEL}-log")).spawn(work)
}

/// \[EXTENSION\] `work`, done for `db` on a free thread of the blocking
/// pool, that thread clocked as the database's while it does
/// (RULES.md D3579). A request run apart from a connection's home and a
/// login's check run so, as each serves the one database while it runs.
/// The clock is read as the work begins and as it ends.
pub(crate) fn apart<T: Send + 'static>(db: Database, work: impl FnOnce() -> T + Send + 'static) -> tokio::task::JoinHandle<T> {
    tokio::task::spawn_blocking(move || {
        let _clocked = db.cpu_clocked();
        work()
    })
}

/// The server's runtime. It has as many I/O threads as `io_threads` says,
/// else half the processors, rounded up. They only move requests and
/// replies while the blocking pool does the work, so they need fewer
/// threads than the processors, which the workers use.
///
/// \[DESIGN\] (RULES.md D2520, D3702) The processors are those the process
/// may run on as it starts, its affinity within its quota
/// (`turborel::threads::allowed`). Under a quota of fewer processors than
/// its affinity, I/O threads made for the machine ran at once on several
/// processors, spent the quota early in each period, and left every thread
/// throttled for the rest of it. The runtime cannot add or drop I/O threads
/// once made, so an allowance that grows while the server runs keeps the
/// I/O threads it started with, which only move requests. The blocking
/// pool makes its threads as they are needed and lets idle ones go, and
/// SERVER.WORKERS, whose default follows the allowance, bounds the
/// statements that run, so it grows and shrinks as that does.
///
/// # Errors
///
/// The system's error if the runtime cannot be made.
pub fn runtime(io_threads: Option<usize>) -> std::io::Result<Runtime> {
    let made = Arc::new(AtomicUsize::new(0));
    let mut builder = Builder::new_multi_thread();
    builder
        .enable_all()
        // [DESIGN] The I/O threads and the blocking threads, where
        // statements run, have the stack every thread of Turborel's has
        // (RULES.md D1472).
        .thread_stack_size(turborel::threads::STACK_BYTES)
        .max_blocking_threads(MAX_WORKERS.saturating_add(MAX_WORKERS).saturating_add(MOST_LOGINS).saturating_add(BLOCKING_SPARE))
        .thread_name_fn(move || format!("{LABEL}-{}", made.fetch_add(1, Ordering::Relaxed)));
    builder.worker_threads(io_threads.unwrap_or(turborel::threads::allowed().div_ceil(2)));
    builder.build()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D55. The server's threads, its I/O
    /// threads and its blocking pool's, are named as the server's.
    #[test]
    fn its_threads_are_named() {
        let runtime = runtime(Some(1)).unwrap();
        let named = || std::thread::current().name().map(str::to_owned);
        let io = runtime.block_on(runtime.spawn(async move { named() })).unwrap();
        let blocking = runtime.block_on(runtime.spawn_blocking(named)).unwrap();
        for name in [io, blocking] {
            assert!(name.as_deref().is_some_and(|n| n.starts_with("turborel-server-")), "{name:?}");
        }
    }

    /// The nanoseconds of CPU this thread ran, as its scheduler tells.
    fn thread_nanos() -> u64 {
        let line = std::fs::read_to_string("/proc/thread-self/schedstat").unwrap();
        line.split_whitespace().next().unwrap().parse().unwrap()
    }

    /// Verifies: [EXTENSION] RULES.md D3579, D3570. Work done apart on the
    /// blocking pool for a database, as a request that found no home or a
    /// login's check, counts in the database's CPU time, which grows by at
    /// least the CPU the work spent, where the system tells it. MC/DC of
    /// the growth is the work's thread clocked (counted) against not
    /// (the database's idle threads alone, far less).
    #[test]
    fn work_apart_counts_in_the_databases_cpu() {
        let runtime = runtime(Some(1)).unwrap();
        let db = Database::new();
        let Some(before) = db.cpu_micros() else { return };
        let spin = || {
            let (began, mut n) = (thread_nanos(), 0_u64);
            while thread_nanos().saturating_sub(began) < 40_000_000 {
                n = std::hint::black_box(n.wrapping_add(1));
            }
            thread_nanos().saturating_sub(began).checked_div(1_000).unwrap()
        };
        let spent = runtime.block_on(async { apart(db.clone(), spin).await }).unwrap();
        let grown = db.cpu_micros().unwrap().saturating_sub(before);
        assert!(grown >= spent, "it grew {grown} microseconds of {spent} spent");
    }
}
