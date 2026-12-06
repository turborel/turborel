//! \[DESIGN\] An entry's value (RULES.md D500). It begins with the hint, the
//! page of the table's leaf its row was in as the entry was written. The
//! hint is four bytes, and 0 for none or for a page past them. Its count
//! follows, left out for one.

use super::{BLinkIndex, corrupt};
use crate::engine::tree::{Updated, hints};
use crate::error::{Code, Result, SqlError};
use crate::index::Key;
use crate::storage::RowId;

/// Bytes of an entry's hint, and of its count.
pub(super) const HINT: usize = 4;

/// The count an entry's value holds.
pub(super) fn count_of(value: &[u8]) -> Result<u32> {
    match value.get(HINT..) {
        Some([]) => Ok(1),
        Some(count) => <[u8; HINT]>::try_from(count).map(u32::from_le_bytes).map_err(|_| corrupt()),
        None => Err(corrupt()),
    }
}

/// The hint an entry's value holds, the table's leaf its row was in.
pub(super) fn hint_of(value: &[u8]) -> Result<u64> {
    value.get(..HINT).and_then(|h| <[u8; HINT]>::try_from(h).ok()).map(|h| u64::from(u32::from_le_bytes(h))).ok_or_else(corrupt)
}

/// The value holding `count` and the hint `leaf`. The hint is 0, none, if
/// `leaf` is past what four bytes hold.
pub(super) fn value_of(count: u32, leaf: u64) -> Vec<u8> {
    let mut value = Vec::with_capacity(HINT.saturating_mul(2));
    put_value_of(&mut value, count, leaf);
    value
}

/// As `value_of`, appended to `out`, the buffer a tree's change puts its
/// value in (`BLinkTree::update_alone_into`), so none is allocated.
pub(super) fn put_value_of(out: &mut Vec<u8>, count: u32, leaf: u64) {
    out.extend_from_slice(&u32::try_from(leaf).unwrap_or_default().to_le_bytes());
    if count != 1 {
        out.extend_from_slice(&count.to_le_bytes());
    }
}

/// The hint for row `row`'s entry. It is the leaf the table noted it in as
/// it wrote the row, else `old`'s, the entry's hint before.
pub(super) fn hint_for(row: RowId, old: Option<&[u8]>) -> Result<u64> {
    match hints::leaf_of(row) {
        Some(leaf) => Ok(leaf),
        None => old.map_or(Ok(hints::NO_LEAF), hint_of),
    }
}

impl BLinkIndex {
    /// The tree's key of the entry of `row` under `key`; refused if the
    /// entry would not fit a node.
    pub(super) fn entry(&self, key: &Key, row: RowId) -> Result<Vec<u8>> {
        let mut entry = self.prefix(key)?;
        entry.extend_from_slice(&row.to_be_bytes());
        let most = self.tree.max_key();
        if entry.len() > most {
            return Err(SqlError::new(
                Code::Unsupported,
                format!(
                    "[DESIGN] an index entry of {} bytes is longer than the limit of {most} bytes for this database's page size; a database created with a larger STORAGE.PAGE_BYTES holds longer entries",
                    entry.len()
                ),
            ));
        }
        Ok(entry)
    }

    /// \[DESIGN\] (RULES.md D3717) `Index::rehint`. The entry of `row` under
    /// `key`, if there, takes the leaf noted for the row on this thread as
    /// its hint, its count kept, written over where it lies, as a value no
    /// longer is (RULES.md D500). One holding that hint already, or a leaf
    /// past what four bytes hold, is left as it is. Index entries are not
    /// logged, and a hint is only a guess, so nothing undoes it.
    pub(super) fn rehinted(&self, key: &Key, row: RowId) -> Result<()> {
        let Some(leaf) = hints::leaf_of(row) else { return Ok(()) };
        self.rehint_entry(&self.entry(key, row)?, leaf, true)
    }

    /// \[DESIGN\] (RULES.md D3870) After the read of row `row`, whose entry
    /// under the key of bytes `key` it lent, gives the entry the leaf the
    /// read was answered in, if the read found its hint stale or none and
    /// no writer owns the entry's leaf then, else the repair is left to a
    /// later read (RULES.md D3871). A change that fails leaves the entry as
    /// it was, a hint being only a guess, so no error is given.
    pub(super) fn refreshed(&self, key: &[u8], row: RowId) {
        let Some(leaf) = hints::take_stale(row) else { return };
        let entry = [key, row.to_be_bytes().as_slice()].concat();
        let _ = self.rehint_entry(&entry, leaf, false);
    }

    /// As `refreshed`, of an entry under `key`, encoded only if the read
    /// found its hint stale.
    pub(super) fn refreshed_of(&self, key: &Key, row: RowId) {
        let Some(leaf) = hints::take_stale(row) else { return };
        let _ = self.entry(key, row).and_then(|entry| self.rehint_entry(&entry, leaf, false));
    }

    /// The entry whose tree key is `entry`, if there, takes `leaf` as its
    /// hint, its count kept, written over where it lies under its leaf's
    /// latch held alone. One holding that hint already, or a leaf past
    /// what four bytes hold, is left. So is one whose leaf another writer
    /// owns, unless `wait`, as a repair a read makes is put off rather
    /// than queued behind a writer (RULES.md D3871).
    fn rehint_entry(&self, entry: &[u8], leaf: u64, wait: bool) -> Result<()> {
        if u32::try_from(leaf).is_err() {
            return Ok(());
        }
        let change = |old: Option<&[u8]>, into: &mut Vec<u8>| {
            let Some(old) = old else { return Ok(Updated::Keep) };
            if hint_of(old)? == leaf {
                return Ok(Updated::Keep);
            }
            put_value_of(into, count_of(old)?, leaf);
            Ok(Updated::Put)
        };
        if wait {
            self.tree.update_alone_into(entry, 0, change)?;
        } else {
            self.tree.update_alone_if_free(entry, 0, change)?;
        }
        Ok(())
    }
}

/// Notes the hint of the entry of row `row` whose value is `value`, for the
/// table's read of the row that follows (`engine/tree/near.rs`).
pub(super) fn noted(row: RowId, value: &[u8]) -> Result<RowId> {
    hints::note(row, hint_of(value)?);
    Ok(row)
}
