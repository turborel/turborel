//! \[EXTENSION\] The threads of a query's parts spread over its replica
//! group (RULES.md D55, D1514). On the node gathering a part, one feeds
//! each member its morsels and takes in what it gives back
//! (`exec/parallel/remote.rs`). On a member, one runs the morsels a part
//! asked of it while its link's own thread reads what the asking node
//! says (`parts/asked.rs`). A feeding thread is named after its member's
//! number and ends when its part's link does, which the part closes as it
//! ends, so none is joined. A member's run is scoped to the part it serves
//! and joined as the part ends.

use std::thread;

use crate::error::{Code, Result, SqlError};

/// The prefix of a part's thread's name.
const PREFIX: &str = "turborel-part";

/// Starts the thread `name`, after `PREFIX`, running `run` until its part
/// ends.
///
/// # Errors
///
/// SQLCODE -918 if the thread cannot be started.
pub(crate) fn part_thread(name: &str, run: impl FnOnce() + Send + 'static) -> Result<()> {
    let label = format!("{PREFIX}-{name}");
    thread::Builder::new()
        .name(label.clone())
        .spawn(run)
        .map(drop)
        .map_err(|e| SqlError::new(Code::Resources, format!("[DESIGN] the thread {label} could not be started: {e}")))
}

/// Runs `run` on the thread `name`, after `PREFIX`, while `here` runs on
/// this one, and ends once both do.
///
/// # Errors
///
/// SQLCODE -918 if the thread cannot be started, `here` then not run.
pub(crate) fn beside(name: &str, run: impl FnOnce() + Send, here: impl FnOnce()) -> Result<()> {
    let label = format!("{PREFIX}-{name}");
    thread::scope(|scope| {
        let started = thread::Builder::new().name(label.clone()).spawn_scoped(scope, run);
        let handle =
            started.map_err(|e| SqlError::new(Code::Resources, format!("[DESIGN] the thread {label} could not be started: {e}")))?;
        here();
        // A run that panicked has told the asker nothing more, which reads its morsels itself.
        drop(handle.join());
        Ok(())
    })
}
