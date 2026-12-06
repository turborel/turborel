//! \[EXTENSION\] (RULES.md D3775) A batch of rows of a table spanning the
//! ranges of its database. Each row goes to the range its key goes to.
//! Those of other ranges wait for their branches, which take them a write
//! of many at a time (`span/queued.rs`), and those of its own range go in
//! together, as any batch does.

use super::{Gone, Together};
use crate::db::State;
use crate::error::Result;
use crate::span::keys::Keyed;
use crate::storage::Row;
use crate::txn::Txn;

impl State {
    /// \[EXTENSION\] Inserts `rows`, of the table of `together` whose keys
    /// `keyed` makes, each on the range its key goes to, as `insert_rows`
    /// inserts them. None if every one goes here, for `insert_rows` to
    /// insert them all.
    ///
    /// # Errors
    ///
    /// As `insert_rows` and `Spanned::queue` fail.
    pub(super) fn insert_spanning(
        &self,
        tx: &Txn,
        together: &Together<'_>,
        (keyed, rows): (&Keyed, &[Row]),
        notes: bool,
    ) -> Result<Option<Gone>> {
        let mut ids = Vec::with_capacity(rows.len());
        let mut here = Vec::new();
        for row in rows {
            let id = self.insert_elsewhere(tx, (together.table, keyed), row)?;
            if id.is_none() {
                here.push(row.clone());
            }
            ids.push(id);
        }
        if here.len() == rows.len() {
            return Ok(None);
        }
        let mut gone =
            if here.is_empty() { Gone { ids: Vec::new(), alone: Vec::new() } } else { self.insert_rows(tx, together, &here, notes)? };
        let (mut local, mut alone) = (gone.ids.drain(..), gone.alone.drain(..));
        let mut all = Gone { ids: Vec::with_capacity(rows.len()), alone: Vec::with_capacity(rows.len()) };
        for id in ids {
            // A row of another range has its keys checked there.
            let (id, was_alone) = match id {
                Some(id) => (Some(id), false),
                None => (local.next(), alone.next().unwrap_or(false)),
            };
            all.ids.extend(id);
            all.alone.push(was_alone);
        }
        Ok(Some(all))
    }
}
