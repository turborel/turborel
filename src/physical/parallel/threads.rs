//! \[DESIGN\] The threads a node's parts may run on, of the system and as
//! EXECUTOR.WORKERS asks (RULES.md D405, D682, D2520).

use crate::db::State;
use crate::settings::EXECUTOR_WORKERS;

/// The threads the system runs at once, as EXECUTOR.WORKERS of 0 asks.
/// \[DESIGN\] (RULES.md D405, D682, D2520) They are the processors the
/// process may run on, asked as the database starts and again as its
/// settings change (`threads/processors.rs`), never as a statement is
/// planned, which would read files of the system's each time.
pub(crate) fn workers_of(db: &State) -> usize {
    match db.settings.count(EXECUTOR_WORKERS) {
        0 => db.jobs.processors().get(),
        n => n,
    }
}
