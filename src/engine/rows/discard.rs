//! \[EXTENSION\] A dropped table's pages freed (`TableStorage::discard`,
//! \[ISO/IEC 9075:1992 §11.18 GR2\]). They are freed when the last reference
//! to it goes, so no reader of an earlier snapshot reads a page given to
//! another use.
//!
//! The pages freed are those of the values each version of each row keeps
//! out of line, the newest in the tree and the older in the undo store. Then
//! come its frozen row groups' pages and their directory's, its zone maps'
//! pages, and the page its statistics are saved in (`rows/stats/saved.rs`).
//! Last come the tree's pages and the table's meta page. A failure cannot be
//! reported from a `drop`, so the pages are then lost to the file, which
//! costs space only. A row's walk ends where the undo store holds no older
//! version, one released or of an earlier life of the store (RULES.md
//! D1546). A walk that reads more versions than the store has given
//! positions names one twice, and is refused as damage.

use std::ops::Bound;
use std::sync::atomic::Ordering;

use super::RowTable;
use super::ids::row_id;
use super::undo::Held;
use super::version::Version;
use crate::engine::tree::Direction;
use crate::error::{Code, Result, SqlError};
use crate::storage::RowId;

impl Drop for RowTable {
    fn drop(&mut self) {
        if self.discarded.load(Ordering::Acquire) {
            // A drop cannot fail, and pages not freed cost space only.
            let _ = self.free_all();
        }
    }
}

impl RowTable {
    /// Frees every page of the table.
    fn free_all(&self) -> Result<()> {
        let most = self.undo.given();
        for entry in self.tree.scan(Bound::Unbounded, Bound::Unbounded, Direction::Forward) {
            let (key, newest) = entry?;
            self.free_versions(row_id(&key)?, Held::from(newest), most)?;
        }
        // Its groups' pages go with the last reader of them, and its
        // segments once a checkpoint without it is committed (RULES.md D1146).
        self.retire_all()?;
        self.frozen.extents.dropped();
        if self.frozen.stored() != 0 {
            let pages = self.group_pages()?;
            let (_, chain) = crate::engine::columns::group::read_chain(&pages, crate::disk::pager::PageId(self.frozen.stored()))?;
            pages.free(&chain);
        }
        self.zones.free_pages()?;
        self.gathered.free_page()?;
        self.tree.free()?;
        self.counted.free_meta()
    }

    /// \[DESIGN\] Frees what each version of row `id` holds out of line,
    /// from `newest` back to the first the undo store holds no older one
    /// of, reading at most `most` of the store (RULES.md D1546).
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if a version is malformed, or the walk reads more than
    /// `most`, so its chain names a version twice.
    pub(super) fn free_versions(&self, id: RowId, newest: Held, most: u64) -> Result<()> {
        let (mut bytes, mut left) = (newest, most);
        loop {
            let older = {
                let version = Version::parse(&bytes)?;
                if !version.deleted {
                    self.free_values(id, version.record);
                }
                self.undo.older(&version)
            };
            let Ok(Some(older)) = older else { return Ok(()) };
            left = left.checked_sub(1).ok_or_else(|| {
                let twice =
                    format!("[DESIGN] RULES.md D1546: row {id}'s older versions are more than the undo store gave, so one is named twice");
                SqlError::new(Code::Corrupt, twice)
            })?;
            bytes = older;
        }
    }
}
