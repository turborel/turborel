//! \[DESIGN\] The row store's side of a following database's replay
//! (RULES.md D1502). Its readers read at the primary's timestamps while it
//! replays, so each change a committed transaction made is written as a
//! version stamped with the timestamp the primary committed it at, over the
//! version it replaces (`History::apply_at`).
//!
//! The version replaced is appended to the undo store, stamped, as a
//! transaction's write appends it (`mvcc/versions.rs`), and the new one
//! names it. It is filed as garbage of that commit, with the columns the new
//! one holds unchanged, whose index entries the two share, and a deletion's
//! row with it (`mvcc/gc.rs`). So collection takes it back, and its index
//! entries, once no snapshot reads before that timestamp, as it does a
//! primary's. A second change of the row by the same transaction is written
//! over the first in place, as no snapshot reads it, which is filed as a
//! primary files a transaction's own version written over. A version made
//! at a later timestamp is there already, and the change is not written
//! again.
//!
//! A following database's readers are the ones that scan, and no read of
//! its primary warms its tables. So the first change replayed into a table
//! warms it, and each keeps its zone as a primary's write does from its
//! warming on. A scan told a condition on a following database passes by
//! zones from its first, waiting for no maintenance (RULES.md D868).
//!
//! The large objects a version replaced named are candidates the sweep at
//! the replay's end frees once no version names them, filed as garbage of
//! the latest commit kept (`lobs/owned.rs`).

use std::sync::atomic::Ordering;

use super::version::{Maker, Version};
use super::{RowTable, corrupt, key};
use crate::error::Result;
use crate::log::Lsn;
use crate::storage::{History, Row, RowId, unchanged};
use crate::txn::Timestamp;

/// How often a write that finds the entry it read changed is tried, as a
/// freeze may take out a frozen row's entry meanwhile (`mvcc/versions.rs`).
const TRIES: u8 = 2;

impl History for RowTable {
    fn apply_at(&self, id: RowId, row: Option<Row>, at: Timestamp) -> Result<()> {
        self.apply_kept(id, row.as_ref(), at)
    }
}

impl RowTable {
    /// Makes row `id` hold `row`, or be absent, as a version committed at
    /// `at`, keeping the version it replaces for the snapshots before. Ids
    /// given from now on are past it.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if the row's newest version was made by a transaction
    /// still open, as replay writes only what committed. Writing it may
    /// fail too.
    pub(super) fn apply_kept(&self, id: RowId, row: Option<&Row>, at: Timestamp) -> Result<()> {
        // Before its id is given, so its zone is known from its first row
        // (RULES.md D868).
        self.zones.warm();
        self.next.fetch_max(id.saturating_add(1), Ordering::SeqCst);
        self.blocks.clear();
        self.reserve_past(id)?;
        let (record, pages) = match row {
            Some(row) => self.encode(id, row)?,
            None => (Vec::new(), Vec::new()),
        };
        let new = (row, record.as_slice());
        for _ in 0..TRIES {
            if self.try_keep(id, new, at).inspect_err(|_| self.free(&pages))? {
                if !self.lobs.columns().is_empty() {
                    self.lobs.note_kept(id, at)?;
                }
                return Ok(());
            }
        }
        self.free(&pages);
        Err(corrupt("a row's entry changed under a replay twice"))
    }

    /// `apply_kept`'s work, `new` the row and its record. It answers false,
    /// having written nothing, if the entry it read was gone or changed by
    /// then.
    fn try_keep(&self, id: RowId, new: (Option<&Row>, &[u8]), at: Timestamp) -> Result<bool> {
        let Some((newest, found)) = self.newest_or_frozen(id)? else { return self.keep_first(id, new, at) };
        let old = Version::parse(&newest)?;
        let made = match self.maker(&old) {
            Maker::Committed(made) => made,
            Maker::Open(_) => return Err(corrupt("a row's newest version is of a transaction open on a following database")),
        };
        if made > at {
            return Ok(true);
        }
        // The same transaction's earlier change, read by no snapshot yet, is
        // written over; an earlier commit's is kept.
        let (older, appended) = if made == at {
            (old.older, None)
        } else {
            let stamped = Version { maker: Maker::Committed(made), ..old }.encode();
            let appended = self.undo.append(&stamped)?;
            (Some(appended), Some(appended))
        };
        let version = Version { maker: Maker::Committed(at), deleted: new.0.is_none(), older, record: new.1 }.encode();
        let thawed = found.is_err();
        let written = match &found {
            Ok(descended) => self.tree.replace_found_placed(descended, &key(id), (&newest, &version))?,
            Err(_) => self.tree.insert_placed(&key(id), &version)?,
        };
        if written.is_none() {
            appended.inspect(|&a| self.undo.release(a));
            self.free(&found.err().unwrap_or_default());
            return Ok(false);
        }
        self.mark_shadow(id);
        if thawed {
            self.frozen.shadow();
        }
        self.kept_over(id, (&newest, new.0), (at, appended))?;
        Ok(true)
    }

    /// Row `id` written at `at` with no version there before, as a row
    /// inserted, or nothing for a row deleted that is not there.
    fn keep_first(&self, id: RowId, (row, record): (Option<&Row>, &[u8]), at: Timestamp) -> Result<bool> {
        if row.is_none() {
            return Ok(true);
        }
        let version = Version { maker: Maker::Committed(at), deleted: false, older: None, record }.encode();
        if self.tree.insert_placed(&key(id), &version)?.is_none() {
            return Ok(false);
        }
        self.mark_shadow(id);
        self.counted.live.fetch_add(1, Ordering::AcqRel);
        self.widen_past(id, row, None)?;
        Ok(true)
    }

    /// What row `id`'s version `newest` leaves once `row` was written over
    /// it at `at`, appended to the undo store at `appended` if kept there.
    /// Its zone is widened, its counts kept, and it is filed as garbage of
    /// the commit, as a transaction's own version written over is if not
    /// kept, with the columns `row` holds unchanged.
    fn kept_over(&self, id: RowId, (newest, row): (&[u8], Option<&Row>), (at, appended): (Timestamp, Option<Lsn>)) -> Result<()> {
        let old = Version::parse(newest)?;
        if !old.deleted && !self.lobs.columns().is_empty() {
            self.lobs.note_candidates(&self.objects(id, old.record)?)?;
        }
        match (old.deleted, row.is_some()) {
            (true, true) => {
                self.counted.live.fetch_add(1, Ordering::AcqRel);
            }
            (false, false) => {
                self.counted.live.fetch_sub(1, Ordering::AcqRel);
            }
            (true, false) | (false, true) => {}
        }
        let shared = match (old.deleted, row) {
            (false, Some(row)) => unchanged(&self.decode(id, old.record, None)?, row, u64::MAX),
            (true, _) | (_, None) => 0,
        };
        self.widen_past(id, row, Some(newest))?;
        let replaced = appended.ok_or_else(|| newest.to_vec());
        self.file_kept((id, at), replaced, shared, row.is_none());
        Ok(())
    }
}
