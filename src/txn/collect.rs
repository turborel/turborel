//! \[DESIGN\] The garbage collection of versions that follows the ends of
//! transactions (RULES.md D29, D445, D450, D451, D920). A transaction's end
//! collects a table it wrote only once a batch of garbage is long due.
//! Until then the table is noted as awaiting collection. The maintenance
//! job's pass, a checkpoint and a close collect every table awaiting, as
//! far as the horizon lets.

use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use super::kept::{key_reads, needs_row};
use super::owed::{Entry, Owed};
use super::{Joined, Sharing, TableLock, Timestamp, Transactions, Txn};
use crate::catalog::{IndexDesc, QualifiedName};
use crate::db::State;
use crate::index::{Index, Key};
use crate::storage::{Kept, Needed, Row, RowId, TableStorage};
use crate::sync::lock_builtin;

/// \[DESIGN\] The commits a table's batch may be due before the end of a
/// transaction that wrote it collects it itself (RULES.md D925). It is four
/// batches (D451). A pass that keeps up takes a batch within the one after
/// it. So the bound is met only when the pass does not run or runs behind
/// the commits, and it bounds the versions held.
const COLLECT_BEHIND: Timestamp = 256;

impl State {
    /// \[DESIGN\] After `tx` ended, the garbage collection of the tables of
    /// `joined` (RULES.md D29, D451, D920, D925). A table is left noted as
    /// awaiting collection, for the maintenance job's pass. One with a batch
    /// due has the pass asked for at once. So the pass, not the end, removes
    /// the versions no open transaction can read, and their index entries.
    /// Only a table whose batch has been due for `COLLECT_BEHIND` commits is
    /// collected here, as the pass is not keeping up or not running. A
    /// failure leaves the garbage for a later collection, because the
    /// transaction has already committed or rolled back. A temporary
    /// table's instances are each collected by their session instead
    /// (`db/temporary.rs`).
    ///
    /// A session that collects once its reply is sent (RULES.md D450) only
    /// notes the tables. That later collection collects them itself (D453).
    pub(super) fn collect_ended(&self, tx: &Txn, joined: &[Joined]) {
        if tx.stop.collects_later() {
            return self.collect_later(tx, joined);
        }
        let horizon = self.tx.horizon();
        // The gate is entered for the first table collected, because most
        // ends find none.
        let (mut gate, mut due) = (None, false);
        for Joined { table, storage } in joined {
            if storage.collection_due(horizon.saturating_sub(COLLECT_BEHIND)) {
                gate.get_or_insert_with(|| self.tx.gate.enter());
                self.collect_noting(table, horizon, false);
            } else {
                due |= storage.collection_due(horizon);
                self.leave_awaiting(table, storage);
            }
        }
        if due {
            self.tx.pass_soon();
        }
    }

    /// Notes the tables of `joined`, written by `tx`, whose session
    /// collects once its reply is sent (RULES.md D450, D453).
    fn collect_later(&self, tx: &Txn, joined: &[Joined]) {
        tx.stop.owe(joined.iter().map(|j| Arc::clone(&j.table)));
        // [DESIGN] RULES.md D795. A table noted already is left so, with
        // nothing shared written.
        let new: Vec<&QualifiedName> =
            joined.iter().map(|j| &*j.table).filter(|t| !self.lock_of(t).is_ok_and(|lock| lock.noted())).collect();
        if new.is_empty() {
            return;
        }
        let mut uncollected = lock_builtin(&self.tx.uncollected);
        for table in new {
            if let Ok(lock) = self.lock_of(table) {
                lock.set_noted(true);
            }
            uncollected.insert(table.clone());
        }
        self.awaiting(&uncollected);
    }

    /// \[DESIGN\] Leaves `table`, of `storage`, whose collection is not due,
    /// for a later one (RULES.md D920). It is noted as awaiting collection
    /// if it holds garbage and is not noted yet. So the ends that follow
    /// write nothing shared (D795). It is noted for maintenance if its
    /// engine has some due, as a collection would have noted it.
    fn leave_awaiting(&self, table: &QualifiedName, storage: &Arc<dyn TableStorage>) {
        if storage.maintenance_due() {
            self.tx.note_maintenance(table);
        }
        let Ok(lock) = self.lock_of(table) else { return };
        if lock.noted() || !storage.uncollected() {
            return;
        }
        let mut uncollected = lock_builtin(&self.tx.uncollected);
        lock.set_noted(true);
        uncollected.insert(table.clone());
        self.awaiting(&uncollected);
    }

    /// \[DESIGN\] Notes as awaiting collection each table whose versions
    /// await it after a replay of the log (RULES.md D920). A replay ends no
    /// transaction, so no end notes the tables it changed. The garbage of
    /// their last commits would otherwise wait for a checkpoint. This holds
    /// for a standby's replay and a recovery's alike.
    pub(crate) fn note_replayed(&self) {
        for table in self.catalog.tables() {
            if let Ok(storage) = self.storage_of(&table.name) {
                self.leave_awaiting(&table.name, storage);
            }
        }
    }

    /// \[DESIGN\] The maintenance job's pass (RULES.md D920). It collects
    /// every table awaiting collection as far as the horizon lets, due or
    /// not, and waits for a collection under way. So one pass takes the
    /// garbage many commits left. An end that leaves a table awaiting after
    /// the pass begins asks for the next.
    pub(crate) fn collect_awaiting(&self) {
        self.tx.pass_begun();
        if self.tx.awaiting.load(Ordering::Acquire) {
            self.gc_waiting(std::iter::empty());
        }
    }

    /// Stores whether tables await collection, as `uncollected` says. It is
    /// stored only when that changes (RULES.md D795).
    fn awaiting(&self, uncollected: &BTreeSet<QualifiedName>) {
        let now = !uncollected.is_empty();
        if self.tx.awaiting.load(Ordering::Relaxed) != now {
            self.tx.awaiting.store(now, Ordering::Release);
        }
    }

    /// Collects each of `tables`, and each table awaiting collection, due or
    /// not. It waits for a collection of a table under way rather than
    /// passing it over (RULES.md D445). This is for a checkpoint, which
    /// needs every table collected as far as the horizon lets. `tables`
    /// names each once, and a table in both is collected once.
    pub(crate) fn gc_waiting<'t>(&self, tables: impl Iterator<Item = &'t QualifiedName> + Clone) {
        let _gate = self.tx.gate.enter();
        let horizon = self.tx.horizon();
        // [DESIGN] RULES.md D795. The set is read only while it holds any.
        let waiting: Vec<QualifiedName> = if self.tx.awaiting.load(Ordering::Acquire) {
            lock_builtin(&self.tx.uncollected).iter().cloned().collect()
        } else {
            Vec::new()
        };
        for table in waiting.iter().filter(|w| !tables.clone().any(|t| t == *w)) {
            self.collect_noting(table, horizon, true);
        }
        for table in tables {
            self.collect_noting(table, horizon, true);
        }
    }

    /// \[DESIGN\] Collects `tables`, those a served session's transactions
    /// wrote since its last collection, as their own ends would have
    /// (RULES.md D450, D453). It collects only those and does not read the
    /// set of tables awaiting collection. That set's collection may be under
    /// way in another session.
    pub(crate) fn gc_owed(&self, tables: &[Arc<QualifiedName>]) {
        let _gate = self.tx.gate.enter();
        let horizon = self.tx.horizon();
        for table in tables {
            self.collect_noting(table, horizon, false);
        }
    }

    /// Collects `table` at `horizon` (`collect_table`), and notes in the
    /// set of tables awaiting collection whether it still does.
    fn collect_noting(&self, table: &QualifiedName, horizon: Timestamp, wait: bool) {
        // Its lock and its storage, found once for its collection.
        let (lock, storage) = (self.lock_of(table).ok(), self.storage_of(table).ok());
        let left = self.collect_table(table, (lock, storage), horizon, wait);
        if unchanged(left, lock.map(|lock| lock.noted())) {
            return;
        }
        let mut uncollected = lock_builtin(&self.tx.uncollected);
        // Asked again under the lock. A commit that added garbage while
        // this one collected, and was passed over (RULES.md D445), has
        // noted the table, and its note must not be taken out.
        let still = || storage.is_some_and(|s| s.uncollected());
        let keep = match left {
            Some(true) => true,
            Some(false) => still(),
            None => false,
        };
        if keep {
            uncollected.insert(table.clone());
        } else {
            uncollected.remove(table);
        }
        if let Some(lock) = lock {
            lock.set_noted(keep);
        }
        self.awaiting(&uncollected);
    }

    /// Collects `table`'s garbage past `horizon`. It returns whether
    /// versions of it still await collection. It returns none if the table
    /// is not there or is temporary. An instance of a temporary table is
    /// collected by its session as its transactions end
    /// (`db/temporary.rs`), and the definition's storage holds nothing.
    fn collect_table(&self, table: &QualifiedName, found: Resolved<'_>, horizon: Timestamp, wait: bool) -> Option<bool> {
        if self.catalog.table(table).is_none_or(|t| t.temporary.is_some()) {
            return None;
        }
        // Not while an index of it is built, which counts every version it
        // finds. Nor with definitions older than its indexes, whose entries
        // for the versions removed would stay. A later transaction collects
        // them.
        let (lock, storage) = (found.0?, found.1?);
        if lock.collection_held() || lock.changed_after(self.generation) {
            return Some(true);
        }
        // One collector at a time (RULES.md D445). Another ending now finds
        // the work under way and passes the table over, noted as awaiting.
        // Nor, at a transaction's end, before it is worth its cost (RULES.md
        // D451). A checkpoint's collection, which waits, takes everything.
        if !wait && !storage.collection_due(horizon) {
            return Some(true);
        }
        let Some(_collecting) = lock.try_collect(wait) else { return Some(true) };
        self.collect_versions(table, (storage, lock), horizon);
        if storage.maintenance_due() {
            self.tx.note_maintenance(table);
        }
        Some(storage.uncollected())
    }

    /// Removes the versions of `table` no reader at or after `horizon`
    /// reads, through `storage`, each with its index entries. An entry not
    /// taken back is owed on `lock` (`txn/owed.rs`).
    fn collect_versions(&self, table: &QualifiedName, (storage, lock): (&Arc<dyn TableStorage>, &TableLock), horizon: Timestamp) {
        // The table's indexes, found as the first version is removed. Most
        // calls remove none, so most never look them up.
        let found: OnceCell<Vec<Found<'_>>> = OnceCell::new();
        let indexes: OnceCell<Vec<(&dyn Index, &IndexDesc, Sharing)>> = OnceCell::new();
        let of_table = || {
            self.catalog.indexes(table).into_iter().filter_map(|ix| Some((ix.name.as_str(), self.collected_part(&ix.name)?, ix))).collect()
        };
        // The entries owed go first. Then each version's entries go as it
        // is removed, and an entry not taken back is owed (`txn/owed.rs`).
        lock.owed.retry(&|name, index| self.collected_part(name).is_some_and(|now| Arc::ptr_eq(&now, index)));
        // [EXTENSION] The global indexes over a partition's rows, whose
        // entries go with its versions. One not taken back is passed over
        // by every reader, which reads its row again (RULES.md D157).
        let globals: OnceCell<Vec<Global>> = OnceCell::new();
        let over = || {
            let all = self.globals_over(table).into_iter();
            all.filter_map(|(ix, partition)| Some((Arc::clone(self.index_of(&ix.name).ok()?), ix, partition))).collect()
        };
        // A version whose every entry its successor shares is not read
        // (RULES.md D750). This never holds in a partition with global
        // indexes, whose entries are each version's own.
        let sharing = || found.get_or_init(of_table).iter().map(|(_, index, ix)| (&***index, *ix, Sharing::of(ix, lock))).collect();
        let needs = |kept: Kept| {
            needs_row(!globals.get_or_init(over).is_empty(), indexes.get_or_init(sharing).iter().map(|&(_, _, shared)| shared), kept)
        };
        // Of a version read, only the columns its entries' keys read (RULES.md D751).
        let reads: OnceCell<Vec<usize>> = OnceCell::new();
        let local = || found.get_or_init(of_table).iter().map(|&(_, _, ix)| ix);
        let read = || key_reads(local().chain(globals.get_or_init(over).iter().map(|(_, ix, _)| ix)));
        let columns = || Some(reads.get_or_init(read).as_slice());
        let removed = |id, row: Row, kept: Kept| {
            remove_global(globals.get_or_init(over), id, &row);
            let found = found.get_or_init(of_table);
            let entries = owed_entries(found, remove_entries(indexes.get_or_init(sharing), id, &row, kept));
            let gone = entries.is_empty();
            if !gone {
                lock.owed.add(Owed { row: id, storage: Arc::clone(storage), entries });
            }
            gone
        };
        // A failure leaves the rest of the garbage for a later call.
        let _ = storage.gc(horizon, &mut Needed { needs, columns: &columns, removed });
    }
}

/// Removes from `indexes` the entries of row `id`, a version collected,
/// whose values are `row` (`IndexDesc::entry_of`). It leaves those it
/// shares with the successor that `kept` names (RULES.md D443). It returns
/// the entries that could not be removed, each as its index's place among
/// `indexes` and its key.
pub(crate) fn remove_entries(indexes: &[(&dyn Index, &IndexDesc, Sharing)], id: RowId, row: &Row, kept: Kept) -> Vec<(usize, Key)> {
    let mut failed = Vec::new();
    for (at, (index, ix, sharing)) in indexes.iter().enumerate() {
        if sharing.shares(kept) {
            continue;
        }
        if let Some(key) = ix.entry_of(row)
            && index.remove(&key, id).is_err()
        {
            failed.push((at, key));
        }
    }
    failed
}

/// A table's lock and its storage, each if the definitions hold it, found
/// once for its collection.
type Resolved<'a> = (Option<&'a Arc<TableLock>>, Option<&'a Arc<dyn TableStorage>>);

/// An index of a table collected, with its name and its description. It
/// is borrowed from the state unless a database following finds only a
/// part of it (`State::collected_part`).
type Found<'a> = (&'a str, Cow<'a, Arc<dyn Index>>, &'a IndexDesc);

/// \[EXTENSION\] A global index over a partition's rows (RULES.md D157),
/// its description, and the partition's id its entries carry.
type Global = (Arc<dyn Index>, IndexDesc, u64);

/// \[DESIGN\] RULES.md D795. Whether a collection that `left` a table
/// changes nothing shared. `left` is garbage left, none left, or none for a
/// table gone. `noted` is whether its lock is noted as awaiting already. A
/// table with garbage left and noted, or gone and not noted, changes
/// nothing.
///
/// MC/DC pairs are in `unchanged_tests`, as (left, noted). They are
/// (garbage, noted) against (garbage, not noted) and (none left, noted),
/// and (gone, not noted) against (gone, noted) and (none left, not noted).
fn unchanged(left: Option<bool>, noted: Option<bool>) -> bool {
    matches!((left, noted), (Some(true), Some(true)) | (None, Some(false)))
}

/// The entries of `failed`, as owed (`txn/owed.rs`). Each holds the place
/// of its index in `found` and its key.
fn owed_entries(found: &[Found<'_>], failed: Vec<(usize, Key)>) -> Vec<Entry> {
    let owed =
        |(at, key)| found.get(at).map(|(name, index, _): &Found<'_>| Entry { name: (*name).to_owned(), index: Arc::clone(&**index), key });
    failed.into_iter().filter_map(owed).collect()
}

/// \[EXTENSION\] Removes the entries of row `id`, a version collected, of
/// `row`, from the global indexes `globals` over its partition. One not
/// taken back is passed over by every reader (RULES.md D157).
fn remove_global(globals: &[Global], id: RowId, row: &Row) {
    for (index, ix, partition) in globals {
        if let (Some(key), Ok(entry)) = (ix.entry_of(row), crate::db::partitions::global::packed(*partition, id)) {
            // An entry not taken back is passed over by every reader.
            let _ = index.remove(&key, entry);
        }
    }
}

impl Transactions {
    /// \[DESIGN\] Whether the pass collecting the tables awaiting collection
    /// is to be asked for (RULES.md D920). It is if some await and no pass
    /// has been asked for since the last began. It counts as asked from now.
    /// Every transaction's end asks, so the flag is read before it is
    /// swapped, and an end that finds a pass asked writes no line every
    /// session shares (RULES.md D3713).
    pub(crate) fn ask_pass(&self) -> bool {
        let asks = self.awaiting.load(Ordering::Acquire)
            && !self.pass_asked.load(Ordering::Acquire)
            && !self.pass_asked.swap(true, Ordering::AcqRel);
        if asks {
            *lock_builtin(&self.pass_since) = Some(Instant::now());
        }
        asks
    }

    /// \[DESIGN\] How long until the pass asked for is to be made (RULES.md
    /// D920). It is made `after` from when it was asked for. Zero means that
    /// time has passed, and none means no pass is asked for. The maintenance
    /// job runs at once for the maintenance noted, and nearly every commit
    /// of a busy table notes some. A pass made with each run would again be
    /// a collection at every commit.
    pub(crate) fn pass_wait(&self, after: Duration) -> Option<Duration> {
        if !self.pass_asked.load(Ordering::Acquire) {
            return None;
        }
        // With no time noted it was asked for at once (`pass_soon`).
        let waited = lock_builtin(&self.pass_since).map_or(after, |since| since.elapsed());
        Some(after.saturating_sub(waited))
    }

    /// \[DESIGN\] A table has a batch due (RULES.md D925), so the pass is
    /// asked for, to be made at once.
    fn pass_soon(&self) {
        if self.pass_now.load(Ordering::Acquire) {
            return;
        }
        *lock_builtin(&self.pass_since) = None;
        self.pass_asked.store(true, Ordering::Release);
        self.pass_now.store(true, Ordering::Release);
    }

    /// Whether the pass's job is to be asked for at once. It is if a pass
    /// was asked for at once and its job has not been since. It counts as
    /// asked from now. As `ask_pass`, the flag is read before it is swapped.
    pub(crate) fn take_pass_soon(&self) -> bool {
        self.pass_now.load(Ordering::Acquire) && !self.pass_told.load(Ordering::Acquire) && !self.pass_told.swap(true, Ordering::AcqRel)
    }

    /// The pass begins. From now an end that leaves a table awaiting asks
    /// for another.
    fn pass_begun(&self) {
        *lock_builtin(&self.pass_since) = None;
        self.pass_asked.store(false, Ordering::Release);
        self.pass_now.store(false, Ordering::Release);
        self.pass_told.store(false, Ordering::Release);
    }
}

#[cfg(test)]
mod unchanged_tests {
    use super::unchanged;

    /// Verifies: [DESIGN] RULES.md D795, a table left with garbage and
    /// noted is unchanged; each condition flipped alone changes the outcome.
    #[test]
    fn a_table_left_noted_changes_nothing() {
        assert!(unchanged(Some(true), Some(true)));
        assert!(!unchanged(Some(true), Some(false)));
        assert!(!unchanged(Some(false), Some(true)));
    }

    /// Verifies: [DESIGN] RULES.md D795, a table gone and not noted is
    /// unchanged; each condition flipped alone changes the outcome.
    #[test]
    fn a_table_gone_and_not_noted_changes_nothing() {
        assert!(unchanged(None, Some(false)));
        assert!(!unchanged(None, Some(true)));
        assert!(!unchanged(Some(false), Some(false)));
        assert!(!unchanged(None, None));
    }
}
