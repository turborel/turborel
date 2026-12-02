//! \[DESIGN\] The threads a node's parts may run on, of the system and as
//! EXECUTOR.WORKERS asks (RULES.md D405, D682).

use std::sync::OnceLock;

use crate::db::State;
use crate::settings::EXECUTOR_WORKERS;

/// The threads the system runs at once, as EXECUTOR.WORKERS of 0 asks.
pub(crate) fn workers_of(db: &State) -> usize {
    match db.settings.count(EXECUTOR_WORKERS) {
        0 => system_threads(),
        n => n,
    }
}

/// \[DESIGN\] (RULES.md D405, D682) The threads the system runs at once,
/// asked of it once, as the first database starts (`Database::over`), by
/// the thread starting it, and kept. Asking as each statement is planned
/// would read files of the system's each time. A thread held to fewer
/// processors than the process has, as a statement's may be, would see
/// only those.
pub(crate) fn system_threads() -> usize {
    *SYSTEM_THREADS.get_or_init(|| std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get))
}

/// The threads the system runs at once, as `system_threads` asked them.
pub(super) static SYSTEM_THREADS: OnceLock<usize> = OnceLock::new();
