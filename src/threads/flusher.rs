//! \[DESIGN\] The thread that syncs a database's log for the commits
//! waiting on it (RULES.md D55, D3964). Group commit runs on it
//! (`txn/group.rs`), which decides when it parks and when it ends. It is
//! not joined, as it ends once idle or once its database is gone.

use crate::error::{Code, Result, SqlError};

/// The flusher's name.
const NAME: &str = "turborel-flusher";

/// Starts the flusher, running `flush`.
///
/// # Errors
///
/// SQLCODE -915 if the thread cannot be started.
pub(crate) fn flusher(flush: impl FnOnce() + Send + 'static) -> Result<()> {
    super::builder(NAME.into())
        .spawn(flush)
        .map(drop)
        .map_err(|e| SqlError::new(Code::Io, format!("[DESIGN] the thread {NAME} could not be started: {e}")))
}
