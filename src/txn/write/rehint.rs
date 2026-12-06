//! \[DESIGN\] (RULES.md D3717) The hints of the index entries an update
//! keeps. An update whose key columns are unchanged keeps its row's entry
//! (RULES.md D443), and so the entry's hint, the leaf the row was in when
//! the entry was made. When the row's write puts it in another leaf, as a
//! split moves it or a longer version no longer fits, or when the read
//! that found it had a hint that was not its leaf, each kept entry takes
//! the leaf the write noted as its hint. So a later read by the key goes
//! straight to the row's leaf (RULES.md D500).

use crate::db::State;
use crate::engine::tree::hints;
use crate::error::Result;
use crate::storage::{Row, RowId};
use crate::txn::writing::Writing;

impl State {
    /// Of row `id` of the table of `writing` made `row`, the entries kept
    /// of the indexes whose key reads only the columns of `kept`, each
    /// takes the leaf the write noted as its hint, if `before`, what the
    /// read that found the row noted, is another. Of a read that noted
    /// nothing, or a write that noted no leaf, no entry is changed.
    ///
    /// # Errors
    ///
    /// An index's storage fails, or its key's expression does.
    pub(super) fn rehint_kept(writing: &Writing<'_>, (id, before): (RowId, Option<u64>), row: &Row, kept: u64) -> Result<()> {
        let Some(before) = before else { return Ok(()) };
        if hints::leaf_of(id).is_none_or(|now| now == before) {
            return Ok(());
        }
        for entries in &writing.indexes {
            if entries.columns == 0 || entries.columns & !kept != 0 {
                continue;
            }
            let key = entries.ix.computed_key(row)?;
            if entries.ix.holds(&key) {
                // Of a global index, the packed id, the row's leaf noted for it.
                let entry = Self::entry_id(entries.partition, id)?;
                entries.index()?.rehint(&key, entry)?;
            }
        }
        Ok(())
    }
}
