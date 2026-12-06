//! \[DESIGN\] Recovery's mending of the indexes reopened, on the database's
//! workers (RULES.md D25, D1497). An index reopened as a checkpoint left it
//! holds the entries of versions undone, redone or folded into one, and
//! lacks those of rows written after it. Mending makes each hold one entry
//! for each row recovery touched, under its key now, and none under any
//! other key its images had. Rows not touched keep their entries.
//!
//! The changes are decoded once more after their undo, as they are redone.
//! The entries of each change's images are gathered then, and taken back
//! in batches on the workers, those of every index spread over every
//! worker by the hash of their row. A removal may change an index's shape,
//! as one that leaves a B-link tree's leaf sparse takes the leaf out and
//! frees its page once no operation on the tree may hold it (RULES.md
//! D814). Made on several workers at once, which leaves were taken out,
//! and which pages freed when, would hang on how the threads met, and so
//! would a database's pages and the room it reports. So an index that can
//! holds its change of shape back while a batch is taken back
//! (`Index::hold_shape`). Its removals then change only entries, and the
//! entries left are the same whatever the order. Once the batch is taken
//! back, each such index makes the change held back, as a tree takes out
//! the leaves noted, each parent's in the order of their pages on one
//! worker, as no two parents' leaves share a page, and frees their pages
//! in the order of their numbers on this thread (`engine/tree/held.rs`).
//! Of an index that cannot, the workers only look the entries up
//! (`Index::holds`), and those it holds are taken back after, in the order
//! the batch met them, by one worker of its own. So a database's pages and
//! the room it reports are the same however its threads ran. The image
//! after of a change logged past the capture the indexes were reopened by
//! is left out, as they hold no entry it made (`Analysis::may_hold`). That takes
//! back the row's key now too, because a row recovery touched is as one of
//! its images left it.
//! The rows each change touched are kept in a list that spills, apart from
//! the changes, and once the replay is done the entry of each row under
//! its key now is made, once. That is the work. The list is read a segment
//! at a time, its rows sorted and each read once, table by table in row
//! order, so the reads of rows near each other share their pages
//! (`TableStorage::get_near`).
//!
//! The entries wanted are gathered in batches of MEMORY.WORK_BYTES, and
//! each batch is made on up to EXECUTOR.WORKERS threads. Each index is
//! mended by a worker of its own, which looks each entry up and adds it by
//! `insert` if it is not there, in the order one thread mending would. The
//! entries of an index whose own load takes adds at once, as a graph of
//! vectors does, are spread over every worker by the hash of their row,
//! and added through that load, ended once every batch is made
//! (`Index::concurrent_load`). A method whose entries depend on the order
//! they are added in, as a full-text index numbers its documents, has the
//! work of each add that writes nothing spread so, and its entries added
//! after in the order one thread mending would add them
//! (`Index::prepared_load`). No two workers add the same entry. Each entry
//! carries the leaf its row's read ended in, which the worker adding it
//! notes first, so its hint is the row's leaf (RULES.md D500, D3716). So
//! the indexes hold what a mending on one thread leaves, entry by entry, or
//! for a graph the same rows and vectors (RULES.md D1529).
//!
//! Each look up costs as much however many rows share its key and however
//! many entries the index holds, as every built-in method looks up the one
//! entry (`Index::holds_one`, RULES.md D2750). So mending is linear in the
//! rows recovery touched. Of an index whose `holds` reads its key's rows,
//! as a plug-in's that answers no ask of one entry, the entries of a batch
//! are grouped by key first, and each key's rows read once for all of
//! them.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use super::analysis::Analysis;
use super::changes::{Changes, RowChange, TouchedRows, decode_change, decode_touched, encode_touched};
use super::{MethodMended, RecoveryReport, Touched, take_back};
use crate::catalog::{IndexDesc, QualifiedName};
use crate::db::{Database, State};
use crate::engine::tree::hints;
use crate::error::{Code, Result, SqlError};
use crate::hash::xxhash::xxh3_64_words;
use crate::index::{Index, Key, LoadKind, Prepared};
use crate::physical::workers_of;
use crate::spill::row_bytes;
use crate::storage::{Near, RowId, same};
use crate::txn::NO_TRANSACTION;

/// The bytes a wanted entry takes beside its key's values, its slot and row.
const ENTRY_BYTES: usize = 32;

/// `run`'s result, its time added to the nanoseconds `spent` counts.
fn timed<T>(spent: &AtomicU64, run: impl FnOnce() -> T) -> T {
    let began = Instant::now();
    let done = run();
    spent.fetch_add(u64::try_from(began.elapsed().as_nanos()).unwrap_or(u64::MAX), Ordering::Relaxed);
    done
}

/// The time the nanoseconds `spent` counts.
fn spent_of(spent: &AtomicU64) -> Duration {
    Duration::from_nanos(spent.load(Ordering::Relaxed))
}

/// An entry a row recovery touched is to hold, in the index of `slot`,
/// and the leaf its table's read of the row noted, by the row's id in its
/// table (`engine/tree/hints.rs`).
struct Wanted {
    slot: usize,
    key: Key,
    row: RowId,
    read: (RowId, u64),
}

/// An index mended, its method, and how its entries are made.
struct Mended {
    name: String,
    method: String,
    index: Arc<dyn Index>,
    /// Whether its concurrent load takes its entries.
    concurrent: bool,
    /// Whether its `holds` looks up the one entry (`Index::holds_one`).
    one: bool,
    /// Whether its entries are spread over every worker, as they are of a
    /// concurrent or prepared load.
    spread: bool,
    /// The entries added, and the nanoseconds spent looking up and adding.
    added: AtomicU64,
    spent: AtomicU64,
}

/// The entry wanted at `at` of `wanted`.
fn placed(wanted: &[Wanted], at: usize) -> Result<&Wanted> {
    wanted.get(at).ok_or_else(|| SqlError::new(Code::Api, "[DESIGN] a mended entry has no place in its batch"))
}

/// What a worker made of an entry wanted, for the thread mending to end in
/// the batch's order.
enum Made {
    /// The work of an add, prepared, of a method whose entries are added
    /// in order.
    Prepared(Prepared),
    /// An entry its index holds, to take back.
    Held,
}

/// The entries wanted of the rows touched, gathered until a batch's bytes,
/// then made on the workers.
struct Batch {
    /// The indexes entries are made in, by slot.
    indexes: Vec<Mended>,
    wanted: Vec<Wanted>,
    bytes: usize,
    /// MEMORY.WORK_BYTES, past which a batch is made.
    most: usize,
    /// EXECUTOR.WORKERS, the threads a batch is made on.
    threads: usize,
    /// Whether its entries are taken back, not made.
    taking: bool,
    /// By slot, whether each index holds its change of shape back while
    /// the batch is taken back, so the workers take back its entries.
    held: Vec<bool>,
}

impl Batch {
    /// A batch made on `threads` threads once it holds `most` bytes.
    fn new(threads: usize, most: usize) -> Batch {
        Batch { indexes: Vec::new(), wanted: Vec::new(), bytes: 0, most, threads: threads.max(1), taking: false, held: Vec::new() }
    }

    /// A batch whose entries are taken back, every entry of a row under a
    /// key, as `new` makes them.
    fn taking(threads: usize, most: usize) -> Batch {
        Batch { taking: true, ..Batch::new(threads, most) }
    }

    /// The slot of index `ix`, `index`.
    fn slot(&mut self, ix: &IndexDesc, index: &Arc<dyn Index>) -> usize {
        if let Some(at) = self.indexes.iter().position(|m| m.name == ix.name) {
            return at;
        }
        let prepared = index.prepared_load(LoadKind::BesideWriters).is_some();
        let concurrent = !prepared && index.concurrent_load(LoadKind::BesideWriters).is_some();
        let (added, spent) = (AtomicU64::new(0), AtomicU64::new(0));
        let (name, method, index) = (ix.name.clone(), ix.method.clone(), Arc::clone(index));
        let one = index.holds_one();
        self.indexes.push(Mended { name, method, index, concurrent, one, spread: prepared || concurrent, added, spent });
        self.indexes.len().saturating_sub(1)
    }

    /// Adds `wanted`, and makes the batch once it holds its bytes.
    fn push(&mut self, wanted: Wanted) -> Result<()> {
        self.bytes = self.bytes.saturating_add(row_bytes(&wanted.key.0)).saturating_add(ENTRY_BYTES);
        self.wanted.push(wanted);
        if self.bytes >= self.most { self.run() } else { Ok(()) }
    }

    /// The worker that makes the entry of `row` in the index of `slot`. Of
    /// a batch taking back, every index's entries are spread by row, as
    /// its workers only look them up.
    fn owner(&self, slot: usize, row: RowId) -> usize {
        let spread = self.taking || self.indexes.get(slot).is_some_and(|m| m.spread);
        let slot = u64::try_from(slot).unwrap_or(u64::MAX);
        let chosen = if spread { xxh3_64_words(&[slot, row], 0) } else { slot };
        let threads = u64::try_from(self.threads).unwrap_or(1);
        usize::try_from(chosen.checked_rem(threads).unwrap_or(0)).unwrap_or(0)
    }

    /// The index of `slot`.
    fn mended(&self, slot: usize) -> Result<&Mended> {
        self.indexes.get(slot).ok_or_else(|| SqlError::new(Code::Api, "[DESIGN] a mended index has no slot"))
    }

    /// Makes the entry `w` if its index lacks it, `known` saying whether
    /// it holds it if that was read before. It gives the work of the add,
    /// prepared, of a method whose entries are added in order. Of a batch
    /// taking back, it takes the entry back if its index holds its change
    /// of shape back, else gives whether the index holds it.
    fn made(&self, w: &Wanted, known: Option<bool>) -> Result<Option<Made>> {
        let mended = self.mended(w.slot)?;
        let index = &mended.index;
        timed(&mended.spent, || {
            if self.taking && self.held.get(w.slot).copied().unwrap_or(false) {
                let gone = known == Some(false);
                return if gone { Ok(None) } else { take_back(&**index, &w.key, w.row).map(|()| None) };
            }
            let held = match known {
                Some(held) => held,
                None => index.holds(&w.key, w.row)?,
            };
            if self.taking {
                return Ok(held.then_some(Made::Held));
            }
            if held {
                return Ok(None);
            }
            // The leaf the read noted, on the thread that adds the entry,
            // so its hint is the one the read gave (RULES.md D500).
            // Of the entry's id, packed with its partition's of a global
            // index (RULES.md D3719).
            hints::note(w.row, w.read.1);
            mended.added.fetch_add(1, Ordering::Relaxed);
            if let Some(load) = index.prepared_load(LoadKind::BesideWriters) {
                return load.prepare((w.key.clone(), w.row)).map(|p| Some(Made::Prepared(p)));
            }
            match index.concurrent_load(LoadKind::BesideWriters) {
                Some(load) => load.add((w.key.clone(), w.row))?,
                None => index.insert(w.key.clone(), w.row)?,
            }
            Ok(None)
        })
    }

    /// Worker `me`'s part of `wanted`, each entry it owns made, in order,
    /// and what is left to end, each with its place in `wanted`. `known`
    /// holds, by place, whether an index holds an entry read before.
    fn part(&self, (wanted, known): (&[Wanted], &[Option<bool>]), me: usize) -> Result<Vec<(usize, Made)>> {
        let mut made = Vec::new();
        for (at, w) in wanted.iter().enumerate().filter(|(_, w)| self.owner(w.slot, w.row) == me) {
            if let Some(m) = self.made(w, known.get(at).copied().flatten())? {
                made.push((at, m));
            }
        }
        Ok(made)
    }

    /// Whether each entry of `wanted` is held, by place, of an index whose
    /// `holds` does not look up the one entry (`Index::holds_one`), and
    /// whose key other entries of the batch want too. Each such key's rows
    /// are read once, and every entry of it is answered from them, so the
    /// rows of a key are read once a batch, not once an entry (RULES.md
    /// D2750). Others are left to `holds`.
    fn known(&self, wanted: &[Wanted]) -> Result<Vec<Option<bool>>> {
        let mut known = vec![None; wanted.len()];
        let grouped = |w: &Wanted| self.indexes.get(w.slot).is_some_and(|m| !m.one);
        let mut keyed: Vec<(usize, &Wanted)> = wanted.iter().enumerate().filter(|(_, w)| grouped(w)).collect();
        keyed.sort_by(|(_, a), (_, b)| (a.slot, &a.key).cmp(&(b.slot, &b.key)));
        for run in keyed.chunk_by(|(_, a), (_, b)| a.slot == b.slot && a.key == b.key).filter(|run| run.len() > 1) {
            let Some((_, first)) = run.first() else { continue };
            let mended = self.mended(first.slot)?;
            let mut rows = timed(&mended.spent, || mended.index.rows(&first.key))?;
            crate::index::visited(rows.len());
            rows.sort_unstable();
            for (at, w) in run {
                if let Some(slot) = known.get_mut(*at) {
                    *slot = Some(rows.binary_search(&w.row).is_ok());
                }
            }
        }
        Ok(known)
    }

    /// Makes the entries gathered, each row's once in each index, on the
    /// workers, then ends what they left in the batch's order: adds those
    /// prepared on this thread. Of a batch taking back, each index that can
    /// holds its change of shape back while the workers take back its
    /// entries, and makes it after. Each entry held by an
    /// index that cannot is then taken back, each index's on one worker
    /// (`taken_back`).
    fn run(&mut self) -> Result<()> {
        let mut seen = HashSet::new();
        let taking = self.taking;
        let wanted: Vec<Wanted> = std::mem::take(&mut self.wanted).into_iter().filter(|w| taking || seen.insert((w.slot, w.row))).collect();
        self.bytes = 0;
        if taking {
            self.held = self.indexes.iter().map(|m| m.index.hold_shape()).collect();
        }
        let known = self.known(&wanted)?;
        let mut made = if self.threads <= 1 { self.part((&wanted, &known), 0)? } else { self.parts((&wanted, &known))? };
        made.sort_unstable_by_key(|(at, _)| *at);
        if self.taking {
            let held: Vec<usize> = made.iter().map(|(at, _)| *at).collect();
            self.taken_back(&wanted, &held)?;
            return self.reshaped();
        }
        for (at, m) in made {
            self.end(placed(&wanted, at)?, m)?;
        }
        Ok(())
    }

    /// Takes back each entry held of `held`, by its place in `wanted`, in
    /// the batch's order. The entries of each index are taken back by one
    /// worker of their own, so the removals in an index that cannot hold
    /// its change of shape back change it as one thread taking back alone
    /// changes it, whatever the other workers do in theirs.
    fn taken_back(&self, wanted: &[Wanted], held: &[usize]) -> Result<()> {
        if held.is_empty() {
            return Ok(());
        }
        let threads = self.threads.min(self.indexes.len()).max(1);
        let next = AtomicUsize::new(0);
        let run = || {
            let me = next.fetch_add(1, Ordering::Relaxed);
            for &at in held {
                let w = placed(wanted, at)?;
                if w.slot.checked_rem(threads) == Some(me) {
                    let mended = self.mended(w.slot)?;
                    timed(&mended.spent, || take_back(&*mended.index, &w.key, w.row))?;
                }
            }
            Ok(())
        };
        for done in crate::threads::on_threads("mend", threads, &run)? {
            done?;
        }
        Ok(())
    }

    /// Makes each change of shape held back while the batch was taken
    /// back, index by index in the order of their slots, each on the
    /// workers as its method can (`Index::reshape_held`).
    fn reshaped(&mut self) -> Result<()> {
        let threads = self.threads;
        for (mended, _) in self.indexes.iter().zip(std::mem::take(&mut self.held)).filter(|(_, held)| *held) {
            timed(&mended.spent, || mended.index.reshape_held(threads))?;
        }
        Ok(())
    }

    /// Ends `made`, what a worker made of `w`: its add prepared. An entry
    /// held is taken back by `taken_back`, and needs nothing here.
    fn end(&self, w: &Wanted, made: Made) -> Result<()> {
        let mended = self.mended(w.slot)?;
        match made {
            Made::Held => Ok(()),
            Made::Prepared(p) => {
                let load = mended.index.prepared_load(LoadKind::BesideWriters);
                let load = load.ok_or_else(|| SqlError::new(Code::Api, "[DESIGN] a prepared entry's index has no prepared load"))?;
                timed(&mended.spent, || load.add_prepared(p))
            }
        }
    }

    /// `part` of `batch`, its entries wanted and what is known of them, on
    /// each worker, a thread each of the thread manager's, the caller's own
    /// among them, joined. Each thread takes the next part not taken.
    fn parts(&self, batch: (&[Wanted], &[Option<bool>])) -> Result<Vec<(usize, Made)>> {
        let next = AtomicUsize::new(0);
        let run = || self.part(batch, next.fetch_add(1, Ordering::Relaxed));
        let mut all = Vec::new();
        for made in crate::threads::on_threads("mend", self.threads, &run)? {
            all.extend(made?);
        }
        Ok(all)
    }

    /// Makes what is left, then ends each concurrent load. Gives the
    /// entries each method was given, in the order first met.
    fn finish(mut self) -> Result<Vec<MethodMended>> {
        self.run()?;
        let mut methods: Vec<MethodMended> = Vec::new();
        for mended in &self.indexes {
            if let Some(load) = mended.index.concurrent_load(LoadKind::BesideWriters).filter(|_| mended.concurrent) {
                timed(&mended.spent, || load.finish(LoadKind::BesideWriters))?;
            }
            let (entries, spent) = (mended.added.load(Ordering::Relaxed), spent_of(&mended.spent));
            match methods.iter_mut().find(|m| m.method == mended.method) {
                Some(m) => (m.entries, m.spent) = (m.entries.saturating_add(entries), m.spent.saturating_add(spent)),
                None => methods.push(MethodMended { method: mended.method.clone(), entries, spent }),
            }
        }
        Ok(methods)
    }
}

impl Database {
    /// Undoes each change of `changes` that does not stand, newest first,
    /// then redoes each that does, oldest first, as `analysis` says, each
    /// counted in `report`. As it redoes them it takes back the entries of
    /// every change's images, and keeps the rows each touched, which it
    /// gives. If `keeping`, a table keeping history keeps the versions
    /// replaced and the entries of their images, which collection takes
    /// back once no snapshot reads them (RULES.md D1502).
    pub(super) fn undone_and_redone(
        &self,
        changes: &mut Changes,
        (analysis, keeping): (&Analysis, bool),
        report: &mut RecoveryReport,
    ) -> Result<Touched> {
        let st = self.snapshot()?;
        let (decoding, taking) = (AtomicU64::new(0), AtomicU64::new(0));
        let decode = |record: &[u8]| timed(&decoding, || decode_change(record, &st.types));
        changes.visit_newest(&decode, &mut |change| {
            if !analysis.stands(change) && self.undo(change, analysis, keeping)? {
                report.undone = report.undone.saturating_add(1);
            }
            Ok(())
        })?;
        let mut touched = Touched::new(st.list_space());
        let mut taken = Batch::taking(workers_of(&st), st.load_area().bytes);
        changes.visit(&decode, &mut |change| {
            let held = analysis.may_hold(change.lsn);
            let kept = keeping && st.storage_of(&change.table).is_ok_and(|s| s.history().is_some());
            if !kept {
                timed(&taking, || st.take_back_images((change, held), &|ix| st.mended(ix), &mut taken))?;
            } else if analysis.stands(change) {
                st.retire_image(change)?;
            }
            let last = change.group.as_ref().map_or(change.row, |(last, _)| *last);
            touched.push(TouchedRows { table: change.table.clone(), first: change.row, last }, &mut encode_touched)?;
            if analysis.stands(change) && self.redo(change, analysis, keeping)? {
                report.redone = report.redone.saturating_add(1);
            }
            Ok(())
        })?;
        timed(&taking, || taken.run())?;
        report.phases.decode = spent_of(&decoding);
        report.phases.take_back = spent_of(&taking);
        Ok(touched)
    }
}

impl State {
    /// Makes every index `kept` chooses hold the entry of each row
    /// `touched` holds, under its key now, as the module's documentation
    /// says. Counts in `report` the time taken reading the rows, and gives
    /// the entries each method was given.
    pub(in crate::db) fn mend_indexes(
        &self,
        touched: &mut Touched,
        kept: impl Fn(&IndexDesc) -> bool,
        report: &mut RecoveryReport,
    ) -> Result<Vec<MethodMended>> {
        let (mut batch, reading) = (Batch::new(workers_of(self), self.load_area().bytes), AtomicU64::new(0));
        let decoding = AtomicU64::new(0);
        let decode = |record: &[u8]| timed(&decoding, || decode_touched(record));
        touched.visit_slices(&decode, &mut |slice| self.wanted_of(slice, &kept, &mut batch, &reading))?;
        let methods = batch.finish()?;
        report.phases.reads = spent_of(&reading);
        report.phases.decode = report.phases.decode.saturating_add(spent_of(&decoding));
        Ok(methods)
    }

    /// Makes the entry of row `row` of `table` under its key now, in each
    /// index `kept` chooses, unless there, on this thread.
    pub(super) fn restore_entry(&self, (table, row): (&QualifiedName, RowId), kept: &impl Fn(&IndexDesc) -> bool) -> Result<()> {
        let mut batch = Batch::new(1, usize::MAX);
        self.wanted_in(table, &mut std::iter::once(row), kept, (&mut batch, &AtomicU64::new(0)))?;
        batch.finish().map(drop)
    }

    /// Whether index `ix` is mended, not built anew, as the database opens.
    /// Every index is of a database following its primary.
    fn mended(&self, ix: &IndexDesc) -> bool {
        let linked = self.logs(ix);
        self.reopening.as_ref().is_none_or(|reopening| !reopening.rebuilds(ix, linked) && !reopening.whole(ix, linked))
    }

    /// Gives `taken` every entry of the row `change` touched under the
    /// keys of its images, in each index `kept` chooses, to take back. A
    /// load's group's are taken back at once. Its image after is left out
    /// unless the indexes may hold what `change` made, `held`. An index
    /// holding that row's entry under that key then held it before the
    /// change, under the image before of the row's first change after the
    /// capture, which is taken back (RULES.md D1497).
    fn take_back_images(&self, (change, held): (&RowChange, bool), kept: &impl Fn(&IndexDesc) -> bool, taken: &mut Batch) -> Result<()> {
        if let Some((_, extent)) = &change.group {
            return self.take_back_group(change, extent, kept);
        }
        // A dropped table has no indexes left to mend (`Database::redo`).
        for (ix, partition) in self.table_indexes(&change.table).into_iter().filter(|(ix, _)| kept(ix)) {
            let Some(index) = self.recovered_part(&ix.name)? else { continue };
            let (slot, row) = (taken.slot(&ix, &index), Self::entry_id(partition, change.row)?);
            // A structure the log holds was given each change's deltas again
            // as recovery replayed them, so it may hold what any change made
            // (RULES.md D1584).
            let held = held || index.logs_structure();
            for key in change.before.iter().chain(change.after.iter().filter(|_| held)).filter_map(|r| ix.entry_of(r)) {
                taken.push(Wanted { slot, key, row, read: (change.row, hints::NO_LEAF) })?;
            }
        }
        Ok(())
    }

    /// \[DESIGN\] (RULES.md D3082) Retires the entry of the image before of
    /// `change`, whose version a database following its primary keeps, in
    /// each index whose statistics leave such an entry out, as the write
    /// the primary made retired it there (`Index::retire`). An image after
    /// of the same key shares the entry, which is left counted. An entry
    /// not made, of a version this replay made and replaced, is none to
    /// retire.
    fn retire_image(&self, change: &RowChange) -> Result<()> {
        let Some(before) = &change.before else { return Ok(()) };
        for (ix, partition) in self.table_indexes(&change.table) {
            let Some(index) = self.recovered_part(&ix.name)? else { continue };
            let Some(key) = ix.entry_of(before).filter(|_| Arc::clone(&index).ranked().is_some()) else { continue };
            if change
                .after
                .as_ref()
                .and_then(|after| ix.entry_of(after))
                .is_some_and(|after| after.0.len() == key.0.len() && after.0.iter().zip(&key.0).all(|(a, b)| same(a, b)))
            {
                continue;
            }
            index.retire(&key, Self::entry_id(partition, change.row)?, true)?;
        }
        Ok(())
    }

    /// Adds to `batch` the entry wanted of each row of `slice`, each row
    /// read once, table by table in row order, the time reading counted in
    /// `reading`.
    fn wanted_of(&self, slice: &[TouchedRows], kept: &impl Fn(&IndexDesc) -> bool, batch: &mut Batch, reading: &AtomicU64) -> Result<()> {
        let mut rows: Vec<(&QualifiedName, RowId)> = slice.iter().flat_map(|t| (t.first..=t.last).map(move |id| (&t.table, id))).collect();
        rows.sort_unstable();
        rows.dedup();
        for of_table in rows.chunk_by(|a, b| a.0 == b.0) {
            if let Some((table, _)) = of_table.first() {
                self.wanted_in(table, &mut of_table.iter().map(|(_, id)| *id), kept, (&mut *batch, reading))?;
            }
        }
        Ok(())
    }

    /// Adds to `batch` the entry of each row of `ids` of `table` under its
    /// key now, in each index `kept` chooses, the time reading counted in
    /// `reading`. A row gone has none.
    fn wanted_in(
        &self,
        table: &QualifiedName,
        ids: &mut dyn Iterator<Item = RowId>,
        kept: &impl Fn(&IndexDesc) -> bool,
        (batch, reading): (&mut Batch, &AtomicU64),
    ) -> Result<()> {
        if self.catalog.table(table).is_none() {
            return Ok(());
        }
        let mut indexes = Vec::new();
        for (ix, partition) in self.table_indexes(table).into_iter().filter(|(ix, _)| kept(ix)) {
            if let Some(part) = self.recovered_part(&ix.name)? {
                indexes.push((ix, partition, part));
            }
        }
        if indexes.is_empty() {
            return Ok(());
        }
        let (storage, mut near) = (self.storage_of(table)?, Near::default());
        for id in ids {
            let Some(now) = timed(reading, || storage.get_near(NO_TRANSACTION, id, None, &mut near))? else { continue };
            // The leaf the read ended in, the row's. A read notes none, so
            // the thread's notes would give a hint to a few rows alone
            // (RULES.md D3716).
            let read = (id, near.leaf().unwrap_or(hints::NO_LEAF));
            for (ix, partition, part) in &indexes {
                if let Some(key) = ix.entry_of(&now) {
                    let slot = batch.slot(ix, part);
                    batch.push(Wanted { slot, key, row: Self::entry_id(*partition, id)?, read })?;
                }
            }
        }
        Ok(())
    }
}

// Unit tests of the work mending does for each method (RULES.md D2750).
#[cfg(test)]
mod linear;
// Unit tests of the work a replica's mending does (RULES.md D2750).
#[cfg(test)]
mod replica;
// Unit tests of the take back on the workers (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
