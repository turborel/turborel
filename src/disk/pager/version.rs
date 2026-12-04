//! \[DESIGN\] A page's version (RULES.md D1642). Every page a pager writes
//! carries one in its trailer, before its number, inside its digest
//! (`format.rs`). It is the version a page written now takes, read once
//! per page as the page is written, never per change of what it holds. A
//! single database gives the commit timestamp of its latest commit
//! (`PageClock`), so a page's version is no older than any commit whose
//! change it may hold. A file no clock is given to writes 0.
//!
//! Reading a page checks its version, under the digest, against a floor
//! (`read_at_least`). A page older than the floor is stale, as a write the
//! disk lost leaves it, or a copy of a page taken before a change it is
//! known to hold, and is refused. A plain read sets no floor, as a single
//! database's pages are kept whole by its shadowed data file and its
//! checkpoints (internals, the storage chapter). The floor is for what
//! knows a page's last version, as page redo and the coherence of a
//! cluster's caches do (internals, the cluster's chapter).
//!
//! This module is the one place a page's version is written, read and
//! checked. Those parts call it, and make no version of their own.

use std::sync::Arc;

use super::{PageId, Pager};
use crate::error::{Code, Result, SqlError};

/// \[DESIGN\] A page's version, as the module's documentation says. They
/// order the writes of one page.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PageVersion(pub u64);

impl PageVersion {
    /// The version of a page written with no clock, and the floor of a
    /// plain read, which every page meets.
    pub const NONE: PageVersion = PageVersion(0);
}

/// \[DESIGN\] What gives the version a page written now takes. The pager
/// asks it once a page, as the page is sealed. It is a trait object
/// because the pager is below what keeps time, which chooses it as the
/// database's files are attached (RULES.md R-SAFE-3).
pub trait PageClock: Send + Sync {
    /// The version a page written now takes. It never goes back.
    fn page_version(&self) -> u64;
}

impl Pager {
    /// \[DESIGN\] Pages written from now on take their versions from
    /// `clock`. A pager takes one clock, as its file is attached, and one
    /// given after is ignored, so the versions of its pages never go back.
    pub fn set_clock(&self, clock: Arc<dyn PageClock>) {
        // A second clock is not taken, as the module's documentation says.
        let _ = self.clock.set(clock);
    }

    /// The version a page written now takes.
    pub fn version_now(&self) -> PageVersion {
        self.clock.get().map_or(PageVersion::NONE, |clock| PageVersion(clock.page_version()))
    }

    /// The version of page `id` as it is on the file, or `None` if it was
    /// never written.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if the page fails its checksum or holds another page's
    /// number; SQLCODE -915 if the file cannot be read.
    pub fn version(&self, id: PageId) -> Result<Option<PageVersion>> {
        if id.0 >= self.on_file.load(std::sync::atomic::Ordering::Acquire) {
            return Ok(None);
        }
        let page = self.read_run(id.0, 1)?;
        Ok(self.unsealed(id.0, &page)?.map(|(_, version)| version))
    }

    /// As `read`, refusing the page if its version is before `floor`.
    ///
    /// # Errors
    ///
    /// As `read`'s; SQLCODE -916 if the page is stale.
    pub fn read_at_least(&self, id: PageId, floor: PageVersion, content: &mut Vec<u8>) -> Result<()> {
        self.read_from(id, floor, content)
    }

    /// Refuses page `id`, of `version`, if it is before `floor`.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 naming the page, its version and the floor.
    pub(super) fn check_version(&self, id: u64, version: PageVersion, floor: PageVersion) -> Result<()> {
        if version >= floor {
            return Ok(());
        }
        Err(SqlError::new(
            Code::Corrupt,
            format!(
                "[DESIGN] RULES.md D1642: page {id} of {} is stale: its version is {}, and one of {} or later was written",
                self.path.display(),
                version.0,
                floor.0
            ),
        ))
    }
}
