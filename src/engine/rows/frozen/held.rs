//! \[DESIGN\] (RULES.md D1173) A group's header as the table holds it,
//! read for the columns its reader asks for (`group/wanted.rs`).
//!
//! \[DESIGN\] (RULES.md D1314) A reader that passes over every group
//! once for every column, as the listing of a table's bytes does, holds
//! none of the headers it reads (`group_passed`). A header read for every
//! column is many times the size of one a scan holds, and a table's headers
//! together may pass the cache's bound. If held, they would push out the
//! headers the scans read again and again.

use std::sync::Arc;

use super::Entry;
use crate::engine::columns::group::{self, Group};
use crate::engine::rows::RowTable;
use crate::error::Result;

impl RowTable {
    /// The group of `entry`, read for the columns `wanted`, or for every
    /// column if none is given (RULES.md D1173). Its header is taken as held
    /// if it was read for them. Else it is read for them and for those it was
    /// read for, and held in its place.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a thread panicked while it held the header's slot,
    /// or as `group::read`.
    pub(in crate::engine::rows) fn group_of(&self, entry: &Entry, wanted: Option<&[usize]>) -> Result<Arc<Group>> {
        let held = entry.slot.get()?;
        if let Some(group) = held.as_ref().filter(|g| g.holds(wanted)) {
            return Ok(Arc::clone(group));
        }
        let all = match (&held, wanted) {
            (Some(group), Some(wanted)) => Some(group.with_columns(wanted)),
            (None, Some(wanted)) => Some(wanted.to_vec()),
            (_, None) => None,
        };
        let group = Arc::new(group::read(&self.pages_of(entry)?, entry.summary.header, self.format.types(), all.as_deref())?);
        self.headers.put(entry.header_key(), &entry.slot, &group);
        Ok(group)
    }

    /// \[DESIGN\] (RULES.md D1314) The group of `entry` with every
    /// column's chunks, for a reader that passes over the table once. Its
    /// header is taken as held if it was read for every column, and that is
    /// not counted as a read of it. Else it is read and not held, so the
    /// cache holds after the pass what it held before it.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a thread panicked while it held the header's slot,
    /// or as `group::read`.
    pub(in crate::engine::rows) fn group_passed(&self, entry: &Entry) -> Result<Arc<Group>> {
        if let Some(group) = entry.slot.peek()?.filter(|g| g.holds(None)) {
            return Ok(group);
        }
        Ok(Arc::new(group::read(&self.pages_of(entry)?, entry.summary.header, self.format.types(), None)?))
    }
}
