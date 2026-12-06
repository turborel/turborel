//! \[DESIGN\] What a server tells of the limit of open files it took as it
//! started (RULES.md D3708), as an event (`Event::OpenFiles`).

use super::Level;

/// \[DESIGN\] The limit of open files a server took as it started, by
/// SERVER.OPEN_FILES_LIMIT (`Event::OpenFiles`). It is a warning if what
/// was asked could not be set, and the server then holds the nearest it
/// could set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenFilesLimit {
    /// SERVER.OPEN_FILES_LIMIT as set.
    pub asked: String,
    /// The soft limit the process holds now, none for no limit.
    pub soft: Option<u64>,
    /// The hard limit the process holds now, none for no limit.
    pub hard: Option<u64>,
    /// Why what was asked could not be set, if it could not.
    pub refused: Option<String>,
}

impl OpenFilesLimit {
    /// How much it matters, a warning if it was refused.
    pub fn level(&self) -> Level {
        if self.refused.is_some() { Level::Warning } else { Level::Info }
    }
}
