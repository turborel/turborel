//! \[EXTENSION\] [ISO/IEC 9075:1992 §21.1] INFORMATION_SCHEMA.RETAINED_HISTORY
//! (RULES.md D2530), an object "associated with INFORMATION_SCHEMA" this
//! implementation adds. Its one row gives the bytes kept so a
//! point-in-time restore or a copy can reach back, by part and in all.
//! They are the archive's segments not removed and the backups completed,
//! as the backup history records them (`db/backup/history/held.rs`), and,
//! of a database kept on a store, the checkpoints kept but the newest and
//! the page versions only they read (`disk/store/history.rs`). The parts
//! of a store are null of a database on none.
//!
//! Each part is kept as what it counts is added and removed, so a read
//! walks neither the history nor the store. A store's parts are first
//! counted by a walk in the background after the database opens (RULES.md
//! D2533). Until it ends they are null, COUNTED is NO, and the total is of
//! the parts counted. A reader never waits for the walk. The database's owner and a
//! user granted the role MONITOR the owner created (`Seen::may_monitor`)
//! see the row, and any other user none.

use std::sync::Arc;

use super::sizes::maybe;
use super::{Seen, SystemTable, counted, text_column, yes};
use crate::catalog::ColumnDesc;
use crate::db::backup::{Backups as Kept, held_bytes};
use crate::disk::store::HistoryCount;
use crate::error::Result;
use crate::storage::Row;

/// The columns of counts, the parts first and then their total. Each may
/// be null, a part that does not apply or is not yet counted, or a count
/// past a BIGINT's (`maybe`, RULES.md D1165). COUNTED follows them.
const COLUMNS: [&str; 5] = ["ARCHIVE_BYTES", "BACKUP_BYTES", "CHECKPOINT_BYTES", "PAGE_VERSION_BYTES", "TOTAL_BYTES"];

/// \[EXTENSION\] INFORMATION_SCHEMA.RETAINED_HISTORY.
pub(super) struct RetainedHistory(pub(super) Arc<Kept>);

impl SystemTable for RetainedHistory {
    fn name(&self) -> &'static str {
        "RETAINED_HISTORY"
    }

    fn columns(&self) -> Vec<ColumnDesc> {
        let mut columns: Vec<ColumnDesc> = COLUMNS.iter().map(|name| counted(name, false)).collect();
        columns.push(text_column(("COUNTED", 3), true));
        columns
    }

    fn rows(&self, seen: &Seen<'_>) -> Result<Vec<Row>> {
        if !seen.may_monitor() {
            return Ok(Vec::new());
        }
        let held = held_bytes(seen.state, &self.0)?;
        let count = self.0.store_history()?;
        let store = match count {
            HistoryCount::Counted(store) => Some(store),
            HistoryCount::NoStore | HistoryCount::Uncounted => None,
        };
        let parts = [Some(held.archive_bytes), Some(held.backup_bytes), store.map(|s| s.checkpoint_bytes), store.map(|s| s.version_bytes)];
        let total = parts.iter().flatten().fold(0_u64, |sum, n| sum.saturating_add(*n));
        let mut row: Row = parts.iter().map(|n| maybe(*n)).collect();
        row.push(maybe(Some(total)));
        row.push(yes(count != HistoryCount::Uncounted));
        Ok(vec![row])
    }
}
