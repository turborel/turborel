//! \[DESIGN\] Garbage collection of row versions (RULES.md D29, D31). What
//! a commit superseded is removed once its timestamp is past the horizon.
//! What an undone change appended is released once the transactions then
//! open in the table have ended. The bookkeeping of transactions no other
//! can be ordered against is dropped too. See `mvcc.rs`.

use std::mem;
use std::sync::atomic::Ordering;

use super::lists::{decode_dead, encode_dead};
use super::{Dead, Maker, Version, Versions};
use crate::engine::rows::undo::Held;
use crate::engine::rows::{RowTable, key};
use crate::error::{Result, SqlError};
use crate::log::Lsn;
use crate::spill::{ListItem, SpillList};
use crate::storage::{Kept, Removed, Row, RowId};
use crate::sync::lock_builtin;
use crate::txn::{NO_TRANSACTION, Timestamp, TxId};

/// The commits a table's earliest garbage waits past the horizon for
/// before a transaction's end collects it (`RowTable::due_at`, RULES.md
/// D451).
const COLLECT_AFTER: u64 = 64;
/// The versions filed as garbage that make a collection due at once
/// (RULES.md D451).
const COLLECT_ITEMS: u64 = 4_096;

impl Versions {
    /// The earliest timestamp of the garbage and of the validated
    /// (`Versions::garbage_due`), `u64::MAX` if neither holds any.
    fn earliest_due(&self) -> Timestamp {
        self.garbage_due.load(Ordering::SeqCst).min(self.validated_due.load(Ordering::SeqCst))
    }
}

impl RowTable {
    /// Removes the garbage of commits at or before `horizon`, each removed
    /// version's row given to `removed` as it goes, a segment of garbage
    /// read at a time.
    pub(in crate::engine::rows) fn collect(&self, horizon: Timestamp, removed: Removed<'_>) -> Result<()> {
        // Noted before anything is released (`RowTable::unpinned`).
        self.collected_at(horizon);
        self.collect_undone();
        let late = self.stamps_left();
        if !late && horizon < self.versions.earliest_due() {
            return self.undo.truncate();
        }
        self.stamp_late();
        let ready = {
            let mut garbage = lock_builtin(&self.versions.garbage);
            let later = garbage.split_off(&horizon.saturating_add(1));
            let ready = mem::replace(&mut *garbage, later);
            self.versions.garbage_due.store(garbage.first_key_value().map_or(u64::MAX, |(&at, _)| at), Ordering::SeqCst);
            ready
        };
        let (mut failure, mut taken) = (None, 0_u64);
        for (at, dead) in ready {
            // A segment at a time; one that cannot be read back is lost to
            // collection, its versions left where they are.
            for segment in dead.into_segments(false, &decode_dead) {
                let items = match segment {
                    Ok(items) => items,
                    Err(e) => {
                        failure.get_or_insert(e);
                        continue;
                    }
                };
                taken = taken.saturating_add(u64::try_from(items.len()).unwrap_or(u64::MAX));
                self.remove_all(items, at, (&mut *removed, &mut failure));
            }
        }
        // Counted down by what was taken. Each item was counted as it was
        // filed (`add_garbage`), and an item filed again is counted again.
        // The garbage of later commits stays counted.
        self.versions.garbage_items.fetch_sub(taken, Ordering::Relaxed);
        {
            let mut validated = lock_builtin(&self.versions.validated);
            validated.drop_through(horizon);
            self.versions.validated_due.store(validated.earliest().unwrap_or(u64::MAX), Ordering::SeqCst);
        }
        self.undo.truncate()?;
        failure.map_or(Ok(()), Err)
    }

    /// `horizon`, or the table's latest collection if later. No reader is
    /// before either.
    pub(in crate::engine::rows) fn collected_horizon(&self, horizon: Timestamp) -> Timestamp {
        horizon.max(self.versions.collected.load(Ordering::SeqCst))
    }

    /// What `read` makes of the entry `newest` of the row of key `k`, read by
    /// a pass with no transaction open, the maintenance thread's, at
    /// `horizon`, or the table's latest collection if later. It is none if
    /// the row has left the tree meanwhile.
    ///
    /// No transaction pins the older versions such a pass goes back to, so
    /// one may be released, and the undo store truncated, as it reads. A
    /// rollback releases one after it puts back the entry naming it. A
    /// collection past the commit that superseded one releases it after it
    /// notes its horizon (`Versions::collected`). So the entry and the
    /// horizon are read again, and `read` tried again, while either has
    /// changed. A failure on the same ones is a real error.
    pub(in crate::engine::rows) fn unpinned<T>(
        &self,
        (k, newest): (&[u8], Vec<u8>),
        horizon: Timestamp,
        read: &mut impl FnMut(&[u8], Timestamp) -> Result<T>,
    ) -> Result<Option<T>> {
        let latest = || horizon.max(self.versions.collected.load(Ordering::SeqCst));
        let (mut entry, mut at) = (newest, latest());
        loop {
            // Lent, not copied, because a pass reads every entry of a range.
            let error = match read(&entry, at) {
                Ok(found) => return Ok(Some(found)),
                Err(e) => e,
            };
            let Some(again) = self.tree.get(k)? else { return Ok(None) };
            let later = latest();
            if again == entry && later == at {
                return Err(error);
            }
            (entry, at) = (again, later);
        }
    }

    /// \[DESIGN\] The commit of the deletion that the newest version
    /// `newest` of a row is, if that deletion is committed (RULES.md D837).
    /// No snapshot at or after it reads the row. So once the horizon reaches
    /// it, every index entry of the row is garbage, as its collection would
    /// find (`remove_dead`). An unreadable version gives none, and is left
    /// for that collection to report.
    pub(in crate::engine::rows) fn deletion_of(&self, newest: &[u8]) -> Option<Timestamp> {
        let version = Version::parse(newest).ok()?;
        let Maker::Committed(at) = self.maker(&version) else { return None };
        version.deleted.then_some(at)
    }

    /// Removes `items`, garbage of `at`, and gives their rows to `removed`.
    /// One that cannot be removed is filed as garbage again, and the first
    /// error is kept in `failure`.
    fn remove_all(&self, items: Vec<Dead>, at: Timestamp, (removed, failure): (Removed<'_>, &mut Option<SqlError>)) {
        for item in items {
            if let Err(e) = self.remove_dead(&item, at, &mut *removed) {
                failure.get_or_insert(e);
                self.add_garbage(at, vec![item], usize::MAX);
            }
        }
    }

    /// \[DESIGN\] Whether a collection at `horizon` is due (RULES.md D451,
    /// D920). It is due once the horizon is `COLLECT_AFTER` commits past the
    /// earliest garbage, or once `COLLECT_ITEMS` versions are filed. So a
    /// table is collected a batch of commits at a time, not by every end,
    /// busy or quiet. It is due too while versions undone by rollbacks wait,
    /// so they are released as soon as the readers that may go back to them
    /// end (RULES.md D29). Stamps left wait with the garbage, because a
    /// reader resolves an unstamped version by its transaction's status.
    pub(in crate::engine::rows) fn due_at(&self, horizon: Timestamp) -> bool {
        horizon.checked_sub(self.versions.earliest_due()).is_some_and(|past| past >= COLLECT_AFTER)
            || self.versions.garbage_items.load(Ordering::Relaxed) >= COLLECT_ITEMS
            || self.versions.undone_waiting.load(Ordering::Relaxed)
    }

    /// Whether anything awaits collection. That is garbage, versions undone
    /// changes appended, validated transactions others may be ordered
    /// against, or stamps left to make.
    pub(in crate::engine::rows) fn awaits_collection(&self) -> bool {
        // Every end that leaves the table asks this, so it is answered
        // without a lock where there is nothing (RULES.md D920). Each word is
        // stored under its list's lock as the list is added to.
        let versions = &self.versions;
        let listed = versions.earliest_due() != u64::MAX;
        if !listed && !versions.undone_waiting.load(Ordering::Relaxed) && versions.queued.load(Ordering::SeqCst) == 0 {
            return false;
        }
        !lock_builtin(&self.versions.garbage).is_empty()
            || !lock_builtin(&self.versions.undone).is_empty()
            || !lock_builtin(&self.versions.validated).is_empty()
            || self.stamps_left()
    }

    /// Adds `dead`, garbage once the horizon reaches `at`. A list begun
    /// for it that `dead` and the `later` bytes still to be filed under
    /// `at` keep within the bytes held never spills, and takes no work
    /// areas (RULES.md D870).
    pub(super) fn add_garbage(&self, at: Timestamp, dead: Vec<Dead>, later: usize) {
        let bytes = dead.iter().map(ListItem::bytes).fold(later, usize::saturating_add);
        let space = self.versions.space_within(bytes);
        let mut garbage = lock_builtin(&self.versions.garbage);
        let list = garbage.entry(at).or_insert_with(|| SpillList::new(space));
        self.versions.garbage_items.fetch_add(u64::try_from(dead.len()).unwrap_or(u64::MAX), Ordering::Relaxed);
        for item in dead {
            // An item that cannot be written is held all the same.
            list.push(item, &mut encode_dead).unwrap_or_default();
        }
        // Written only when it moves back (RULES.md D795).
        if at < self.versions.garbage_due.load(Ordering::SeqCst) {
            self.versions.garbage_due.fetch_min(at, Ordering::SeqCst);
        }
    }

    /// Adds `appended`, the version a change of `tx` appended, now that the
    /// change is undone. It is released once every other transaction now
    /// open in the table has ended. A reader of the table begins in it
    /// before it reads, so one that read the undone version, and may go
    /// back to `appended`, is open in it now. `tx` is not counted, because
    /// it reads its own versions and never the committed ones they
    /// replaced. It is not filed by timestamp, as a commit's garbage is. A
    /// reader that begins in the table from now on finds the version put
    /// back, whatever its snapshot. And a timestamp past the snapshots of
    /// those open would wait for a commit to come.
    pub(super) fn add_undone(&self, tx: TxId, appended: Lsn) {
        let space = self.versions.space();
        // Under the lock collection reads the transactions open by, so it
        // never releases by what was open before this is added.
        let mut undone = lock_builtin(&self.versions.undone);
        let newest = self.versions.open.newest_but(tx);
        let list = undone.entry(newest.unwrap_or(NO_TRANSACTION)).or_insert_with(|| SpillList::new(space));
        // An item that cannot be written is held all the same.
        list.push(Dead::Undone(appended), &mut encode_dead).unwrap_or_default();
        self.versions.undone_waiting.store(true, Ordering::Relaxed);
    }

    /// Releases the versions undone changes appended for which no
    /// transaction then open in the table is still open. Those are the ones
    /// added when each transaction then open was older than the oldest open
    /// now.
    fn collect_undone(&self) {
        let ready = {
            let mut undone = lock_builtin(&self.versions.undone);
            if undone.is_empty() {
                return;
            }
            let oldest = self.versions.open.oldest();
            let later = oldest.map(|tx| undone.split_off(&tx)).unwrap_or_default();
            self.versions.undone_waiting.store(!later.is_empty(), Ordering::Relaxed);
            mem::replace(&mut *undone, later)
        };
        // A segment that cannot be read back is lost, its versions kept in
        // the undo store until the database closes.
        let segments = ready.into_values().flat_map(|list| list.into_segments(false, &decode_dead));
        for item in segments.flatten().flatten() {
            // Each a `Dead::Undone`, which only releases its position, of no
            // timestamp.
            let _ = self.remove_dead(&item, 0, &mut |_, _, _| true);
        }
    }

    fn remove_dead(&self, dead: &Dead, at: Timestamp, removed: Removed<'_>) -> Result<()> {
        match dead {
            // If its index entries went with it (`removed`), its zone counts
            // one version superseded fewer. Else that waits until they go
            // (`TableStorage::taken_back`).
            Dead::Own(id, bytes, unchanged) => {
                if self.remove_version((*id, bytes), Kept { at, unchanged: *unchanged }, removed)? {
                    self.zones.superseded(*id, false);
                }
                Ok(())
            }
            Dead::Older(id, appended, unchanged) => {
                let kept = Kept { at, unchanged: *unchanged };
                let older = self.undo.read(*appended).map_err(|e| self.lost_row(e, *id, super::gone::Walker::Collecting))?;
                let gone = self.remove_version((*id, &older), kept, removed)?;
                self.undo.release(*appended);
                if gone {
                    self.zones.superseded(*id, false);
                }
                Ok(())
            }
            Dead::Undone(appended) => {
                self.undo.release(*appended);
                Ok(())
            }
            Dead::Objects(ids) => {
                self.free_objects(ids);
                Ok(())
            }
            Dead::Deletion(id) => {
                let k = key(*id);
                let Some(newest) = self.tree.get(&k)? else { return Ok(()) };
                let version = Version::parse(&newest)?;
                // A frozen row's deletion is kept, so its group's row is not
                // seen again (`rows/frozen.rs`).
                if version.deleted && self.maker(&version) == Maker::Committed(at) && !self.frozen_holds(*id) {
                    self.tree.delete_if(&k, &newest)?;
                    // Its zone may be visible now (`rows/zones.rs`).
                    self.zones.unsettle(*id);
                }
                Ok(())
            }
        }
    }

    /// The row of the version garbage `item` of `at` superseded, `columns`
    /// decoded, or all, and what its successor kept; none for a deletion,
    /// or no version.
    pub(super) fn garbage_row(&self, (at, item): (Timestamp, Dead), columns: Option<&[usize]>) -> Result<Option<(RowId, Row, Kept)>> {
        let (id, bytes, unchanged) = match item {
            Dead::Own(id, bytes, unchanged) => (id, Held::from(bytes), unchanged),
            Dead::Older(id, appended, unchanged) => (id, self.undo.read(appended)?, unchanged),
            Dead::Deletion(_) | Dead::Undone(_) | Dead::Objects(_) => return Ok(None),
        };
        let version = Version::parse(&bytes)?;
        if version.deleted {
            return Ok(None);
        }
        Ok(Some((id, self.decode(id, version.record, columns)?, Kept { at, unchanged })))
    }

    /// Frees what version `bytes` of row `id` holds out of line, and gives
    /// its row to `removed`, with what its successor `kept`. It answers
    /// whether the row's index entries are gone, as `removed` says. A
    /// deletion has none.
    fn remove_version(&self, (id, bytes): (RowId, &[u8]), kept: Kept, removed: Removed<'_>) -> Result<bool> {
        let version = Version::parse(bytes)?;
        if version.deleted {
            return Ok(true);
        }
        // One whose every entry its successor shares is not read (RULES.md
        // D750). Of one that is read, only the columns its entries read are
        // decoded (D751).
        let gone = if removed.needs(kept) {
            let row = self.decode(id, version.record, removed.columns())?;
            removed.removed(id, row, kept)
        } else {
            true
        };
        self.free_values(id, version.record);
        Ok(gone)
    }

    /// Counts a change undone, an insert taken out or a deletion put back.
    pub(super) fn count_undone(&self, version: &Version<'_>, inserted: bool) {
        if inserted {
            self.counted.live.fetch_sub(1, Ordering::AcqRel);
        } else if version.deleted {
            self.counted.live.fetch_add(1, Ordering::AcqRel);
        }
    }
}

impl RowTable {
    /// \[DESIGN\] Files what a following database's replay replaced in row
    /// `id` at `at`, as a commit files it (RULES.md D1502). That is the
    /// version appended to the undo store where `replaced` says, or else
    /// the version of the same commit written over, whose bytes it holds,
    /// with the columns its successor holds `unchanged`, and the row itself
    /// if the successor deletes it. The version superseded leaves its zone
    /// not visible until collected.
    pub(in crate::engine::rows) fn file_kept(
        &self,
        (id, at): (RowId, Timestamp),
        replaced: std::result::Result<Lsn, Vec<u8>>,
        unchanged: u64,
        deleted: bool,
    ) {
        self.zones.superseded(id, true);
        let mut dead = vec![match replaced {
            Ok(appended) => Dead::Older(id, appended, unchanged),
            Err(own) => Dead::Own(id, own, unchanged),
        }];
        if deleted {
            dead.push(Dead::Deletion(id));
        }
        self.versions.add_garbage(at, dead, 0);
    }

    /// \[DESIGN\] Files the large objects `ids` as garbage of the commit at
    /// `at`, freed once no snapshot reads before it (RULES.md D1502).
    pub(in crate::engine::rows) fn file_objects(&self, at: Timestamp, ids: Vec<u64>) {
        if !ids.is_empty() {
            self.versions.add_garbage(at, vec![Dead::Objects(ids)], 0);
        }
    }
}
