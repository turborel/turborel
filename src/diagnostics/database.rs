//! \[EXTENSION\] What a server tells of a database it serves beside its
//! default as it is opened, closed or fails (RULES.md D1551), as an event
//! (`Event::Database`).

use super::Level;

/// \[EXTENSION\] What became of a database a server serves beside its
/// default (`Event::Database`, RULES.md D1551).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DatabaseChange {
    /// It was opened, and its sessions are served.
    Opened,
    /// It was closed, its connections ended first.
    Closed,
    /// It could not be opened, or a failure of its own closed it. Why, as
    /// its error says.
    Failed(String),
}

impl DatabaseChange {
    /// How much it matters, a failure an error.
    pub(super) fn level(&self) -> Level {
        match self {
            DatabaseChange::Opened | DatabaseChange::Closed => Level::Info,
            DatabaseChange::Failed(_) => Level::Error,
        }
    }
}
