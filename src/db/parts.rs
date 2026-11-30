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
        self.snapshot()?.spreading.set(spreader);
        Ok(())
    }

    /// \[EXTENSION\] (RULES.md D1512, D1516) Serves the part another member
    /// asks over `link`, until the member closes it. The member is waited
    /// for to have applied the log through the part's snapshot for up to
    /// `catch_up`. The part runs as the asking session's authorization
    /// identifier, read at that snapshot. A part it cannot serve so is
    /// declined, and the asking member reads it itself.
    ///
    /// # Errors
    ///
    /// SQLCODE -919 if the link is lost before the part is opened, or its
    /// first message is no part's.
    pub fn serve_part(&self, link: &dyn PartLink, catch_up: Duration) -> Result<()> {
        crate::parts::asked::serve(self, link, catch_up)
    }
}
