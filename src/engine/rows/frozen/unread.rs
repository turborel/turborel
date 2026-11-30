//! \[DESIGN\] A table's directory of groups is read as it is first used,
//! not as the table opens (RULES.md D1496). The directory holds a summary
//! of each group, so reading it as the table opened would read more the
//! more rows the table has frozen, and a database would take longer to
//! open the larger it is.
//!
//! So a table opened notes the directory's first page, as its meta page
//! names it, and reads nothing of it. The first call that needs the
//! directory, a scan, a read of a row, a write, a freeze, a count or the
//! planner's cost, reads it whole, under a lock, as the table opened read
//! it before. A call that comes meanwhile waits for that read, then uses
//! the directory it made. A table whose directory is not read is due for
//! maintenance, so the database's maintenance job reads it soon after the
//! database opens, off any statement's time, and the look at whether it
//! is due reads nothing. Until it is read the table is taken to hold
//! groups of every row id, so a write marks its row's shadow bit through
//! the directory, which reads it first. Recovery reads it before it settles
//! the groups of loads open at a crash, which the read finds (`stamped.rs`),
//! unless its first page says it holds none, as it says of each directory
//! stored with no load open. A directory that cannot be read refuses each
//! call that needs it, as it refused the open before, and is read again by
//! the next.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::{Directory, stamped};
use crate::disk::pager::PageId;
use crate::engine::columns::group;
use crate::engine::rows::{RowTable, corrupt};
use crate::error::Result;
use crate::storage::RowId;
use crate::sync::{lock, write};

impl RowTable {
    /// Notes the directory whose first page is `first`, as the meta page
    /// names it, 0 for none. It is read on first use.
    pub(in crate::engine::rows) fn load_directory(&self, first: u64) {
        if first == 0 {
            return;
        }
        self.frozen.stored.store(first, Ordering::Release);
        // Held to have groups of every row id until it is read, so a table
        // of the row store that holds groups is not taken as plain.
        self.frozen.end_groups(RowId::MAX);
        self.frozen.unread.store(first, Ordering::Release);
    }

    /// The directory, read now if it is not yet.
    ///
    /// # Errors
    ///
    /// Those of reading it, and SQLCODE -916 if it is malformed.
    pub(in crate::engine::rows) fn groups(&self) -> Result<Arc<Directory>> {
        if self.frozen.unread.load(Ordering::Acquire) != 0 {
            let _reading = lock(&self.frozen.reading)?;
            let first = self.frozen.unread.load(Ordering::Acquire);
            if first != 0 {
                self.read_directory(first)?;
                self.frozen.unread.store(0, Ordering::Release);
            }
        }
        self.frozen.current()
    }

    /// Whether its directory is stored and not yet read, which makes the
    /// table due for maintenance.
    pub(in crate::engine::rows) fn groups_unread(&self) -> bool {
        self.frozen.unread.load(Ordering::Acquire) != 0
    }

    /// Whether the directory not yet read was stored with groups of a load
    /// open, which its first page alone tells.
    ///
    /// # Errors
    ///
    /// Those of reading the page.
    pub(in crate::engine::rows) fn stamped_unread(&self) -> Result<bool> {
        let first = self.frozen.unread.load(Ordering::Acquire);
        if first == 0 {
            return Ok(false);
        }
        Ok(stamped::stamped_head(&self.group_pages()?.get(PageId(first))?))
    }

    /// \[DESIGN\] The directory, held by a read by row id from before it
    /// finds the row's entry until it has fetched the values it keeps out
    /// of line, so a freeze taking the entry out meanwhile does not free
    /// them under it (`freeze.rs`, RULES.md D1140). None of a table that
    /// has never frozen rows, whose reads share no word for it.
    pub(in crate::engine::rows) fn pinned(&self) -> Option<Arc<Directory>> {
        if self.frozen.plain() { None } else { self.groups().ok() }
    }

    /// Reads the directory whose first page is `first`, its groups'
    /// segments, and the shadow bits of the tree's entries in their ranges.
    fn read_directory(&self, first: u64) -> Result<()> {
        let pages = self.group_pages()?;
        let (bytes, _) = group::read_chain(&pages, PageId(first))?;
        let (count, stamps, rest) = stamped::counted(&bytes)?;
        let summaries = group::read_summaries(rest, self.format.types())?;
        if summaries.len() != count {
            return Err(corrupt("its groups' directory is not whole"));
        }
        let groups = self.unstamped(self.placed_entries(summaries)?, &stamps);
        if groups.windows(2).any(|w| w.first().zip(w.get(1)).is_some_and(|(a, b)| a.summary.last >= b.summary.first)) {
            return Err(corrupt("its groups' row ids overlap"));
        }
        let end = groups.last().map_or(0, |e| e.summary.last.saturating_add(1));
        *write(&self.frozen.directory)? = Arc::new(Directory::of(groups));
        self.frozen.end_groups(end);
        self.mark_opened()
    }
}

#[cfg(test)]
mod tests;
