//! \[EXTENSION\] The threads of a query's parts spread over its replica
//! group (RULES.md D55, D1515). On the node gathering a part, one feeds
//! each member its morsels and takes in what it gives back
//! (`exec/parallel/remote.rs`). On a member, one runs the morsels a part
//! asked of it while its link's own thread reads what the asking node
//! says (`parts/asked.rs`). Each is named after its member's number and
//! ends when its part's link does, which the part closes as it ends, so
//! none is joined.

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
