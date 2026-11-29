//! \[DESIGN\] The log a checkpoint writes its record in (RULES.md D25).

use std::sync::Arc;

use crate::db::{State, api};
use crate::error::Result;
use crate::log::record::{Change, Record};
use crate::log::{Log, Lsn};
use crate::txn::NO_TRANSACTION;

impl State {
    /// The log of a database opened from its files.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if it has none.
    pub(super) fn file_log(&self) -> Result<Arc<dyn Log>> {
        self.log.clone().ok_or_else(|| api("[DESIGN] a database opened from its files has a log"))
    }
}

/// Logs a checkpoint record in `log`, and returns where it ends.
///
/// # Errors
///
/// The log's error appending it.
pub(super) fn checkpoint_record(log: &dyn Log) -> Result<Lsn> {
    log.append(&Record { tx: NO_TRANSACTION, change: Change::Checkpoint }.encode())
}
