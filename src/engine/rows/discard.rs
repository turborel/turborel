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
//! costs space only. Versions a crash left in the pages name older ones the
//! undo store no longer has (`rows/recovery.rs`). Those are not followed.

use std::collections::BTreeSet;
use std::ops::Bound;
use std::sync::atomic::Ordering;

use super::RowTable;
use super::ids::row_id;
use super::undo::Held;
use super::version::Version;
use crate::engine::tree::Direction;
use crate::error::Result;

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
        for entry in self.tree.scan(Bound::Unbounded, Bound::Unbounded, Direction::Forward) {
            let (key, newest) = entry?;
            let id = row_id(&key)?;
            let mut bytes = Held::from(newest);
            // \[DESIGN\] A chain that names a version it walked already,
            // as one a process that lost its database to another may hold,
            // ends the walk, so the drop ends.
            let mut walked = BTreeSet::new();
            loop {
                let version = Version::parse(&bytes)?;
                if !version.deleted {
                    self.free_values(id, version.record);
                }
                let next = version.older.filter(|at| walked.insert(*at));
                let Some(older) = next.and_then(|at| self.undo.read(at).ok()) else { break };
                bytes = older;
            }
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
}
