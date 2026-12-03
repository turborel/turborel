//! \[EXTENSION\] What a server gives a database of a replica group so its
//! queries' parallel parts spread over the group, and serves of the parts
//! other members ask of it (`parts.rs`, RULES.md D1515).

use std::sync::Arc;
use std::time::Duration;

use super::Database;
use crate::error::Result;
use crate::parts::{PartLink, Spreader};

impl Database {
    /// \[EXTENSION\] (RULES.md D1515) Spreads its queries' parts over the
    /// members `spreader` offers from now on, or over none if it is None.
    /// A part spreads only as far as EXECUTOR.SPREAD_MEMBERS asks.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn set_spreader(&self, spreader: Option<Arc<dyn Spreader>>) -> Result<()> {
        self.snapshot()?.jobs.spreading().set(spreader);
        Ok(())
    }

    /// \[EXTENSION\] (RULES.md D1518) The threads it runs a part another
    /// member asks on, its EXECUTOR.WORKERS or, at 0, the system's, as a
    /// server states them to the other members as each link opens. A later
    /// change of the setting is stated on the next link, and a part asked
    /// for more threads is still given no more than these.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn part_threads(&self) -> Result<u32> {
        let state = self.snapshot()?;
        Ok(u32::try_from(crate::physical::workers_of(&state)).unwrap_or(u32::MAX))
    }

    /// \[EXTENSION\] (RULES.md D1512, D1516) Serves the part another member
    /// asks over `link`, until its morsels are done or the link is lost. It
    /// waits up to `catch_up` to have applied the log through the part's
    /// position. The part runs as the asking session's authorization
    /// identifier and role, read at the part's snapshot. A part it cannot
    /// serve so is declined, and the asking member reads it itself. A link
    /// lost before the part is opened, or opened by another message, ends
    /// it with nothing done.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn serve_part(&self, link: &Arc<dyn PartLink>, catch_up: Duration) -> Result<()> {
        crate::parts::asked::serve(self, link, catch_up)
    }
}
