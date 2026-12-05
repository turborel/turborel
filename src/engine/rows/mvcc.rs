//! \[DESIGN\] Multi-version concurrency control in the row store (RULES.md D29, D31).
//!
//! The newest version of each row is in the table's tree. Older committed
//! versions are in the undo store (`undo.rs`), and each version names the one
//! before it (`version.rs`). A transaction sees the versions committed at or
//! before its snapshot, and its own. Outside a transaction, a read sees the
//! newest committed version.
//!
//! A transaction's first change to a row appends the committed version to the
//! undo store and puts its own version in the tree in one compare-and-set, so
//! only one of two writers succeeds. A write is refused (SQLCODE -911) if
//! another open transaction has changed the row, or if a transaction committed
//! a change to it after this one's snapshot. Under LOCKS.WAIT ON the
//! coordinator turns the refusal into a wait for the transaction that holds the
//! row to end, and then tries the write again (`txn/write.rs`, RULES.md D28,
//! D29).
//!
//! Below SERIALIZABLE (`TableStorage::read_mode`), a transaction reads at the
//! snapshot it is told, which only moves forward, and records its reads only
//! when told they are checked. Its writes are checked against the snapshot it
//! reads at, so no update is lost. It validates from the snapshot of its first
//! recorded read, which may refuse slightly more than it must.
//!
//! Validation runs both ways under the table's validation lock. A transaction
//! committing at *c* is refused (SQLCODE -911) if it read something a
//! transaction validated between its snapshot and *c* wrote. It is also refused
//! if it wrote something read by a transaction validated after *c* from a
//! snapshot before *c*. A row read by id is matched by id. A read by condition,
//! through a filtered scan or an index, is matched against the rows the writer
//! changed, before and after each change, which catches phantoms. A read
//! through a spatial index is matched by the envelopes of those rows'
//! geometries against the region it read (RULES.md D134). A scan with no
//! condition counts as reading the whole table. A transaction that wrote
//! nothing commits at its snapshot and is never checked (`txn.rs`).
//!
//! Commit stores the commit timestamp in the store's status table, which makes
//! every version the transaction wrote committed at once (RULES.md D440). Each
//! is stamped after the transaction's locks are released (`stamps.rs`,
//! `status.rs`).
//!
//! Rollback puts back the entries its changes replaced, newest first. A failed
//! statement does so back to its savepoint. What an undone change appended to
//! the undo store is kept until every other transaction then open in the table
//! has ended, because one may have read the undone version (`gc.rs`).
//!
//! Once a commit is past the horizon, the oldest open snapshot, what it
//! superseded is garbage. Out-of-line values are freed, rows are returned so
//! their index entries can go (`TableStorage::gc`), and the undo store is
//! truncated.
//!
//! What a transaction keeps stays bounded (RULES.md D38). Past
//! TRANSACTIONS.TRACKED_ROWS rows or conditions, its reads count as reading the
//! whole table and its validated writes as writing every row, which may refuse
//! a commit it need not. Past as many envelopes, its regions merge into one
//! rectangle of each column. Its changes and a commit's garbage spill past
//! TRANSACTIONS.HELD_BYTES (`lists.rs`). Changed rows shrink to each column's
//! least and greatest value past the same limit (`reads.rs`). A commit whose
//! changes can't be read back counts as committed and is never stamped.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};

mod commit;
mod found;
mod gc;
mod gone;
mod lists;
mod open;
mod opens;
mod patch;
mod pending;
mod reads;
mod stamps;
mod status;
mod versions;
mod write;

use commit::Certified;
use lists::{decode_change, encode_change};
pub(in crate::engine::rows) use reads::{EVERY_COLUMN, Read, columns_mask};
use reads::{Images, Reads};
use stamps::Unstamped;
pub(in crate::engine::rows) use status::Statuses;

use super::options::Bounds;
use super::undo::{Held, Seen};
use super::version::{Maker, Version};
use super::{RowTable, key};
use crate::catalog::TableDesc;
use crate::disk::pager::PageId;
use crate::engine::tree::{Descended, Placed};
use crate::error::{Code, Result, SqlError};
use crate::hash::xxhash::Xxh3Set;
use crate::log::Lsn;
use crate::spill::{DEFAULT_SPILL_BATCH, ListSpace, SpillList, WorkAreas};
use crate::storage::{Newest, Row, RowId};
use crate::sync::lock_builtin;
use crate::txn::{ReadMode, Timestamp, TxId};
use crate::value::types::TypeRegistry;

/// SQLCODE -911, for a row another transaction changed. The message does not tell the row id, which means nothing to whoever reads it.
fn conflict() -> SqlError {
    SqlError::new(
        Code::Conflict,
        "[DESIGN] a row it would change was changed by a transaction this one does not see, or is being changed; run the transaction again",
    )
}

/// What a write of a row checks its newest committed version against.
#[derive(Debug, Clone, Copy)]
pub(super) enum Past {
    /// That the transaction's snapshot sees it.
    Snapshot,
    /// That it committed at this timestamp, which `TableStorage::newest` gave (`TableStorage::write_newest`).
    Stamp(Timestamp),
}

/// A row's newest version, and, if it is one made of its frozen values,
/// the pages of its values out of line; else where the tree's descent found it (`RowTable::newest_or_frozen`).
pub(in crate::engine::rows) type Found = (Vec<u8>, std::result::Result<Descended, Vec<PageId>>);

/// Who reads.
#[derive(Debug, Clone, Copy)]
pub(super) enum Reader {
    /// A transaction, at its snapshot.
    At { tx: TxId, snapshot: Timestamp },
    /// No transaction. It reads the newest committed versions.
    Latest,
}

impl Reader {
    /// Whether it sees a version `maker` made. A commit not yet stamped
    /// counts as open unless the maker is looked up first (`RowTable::maker`).
    pub(super) fn sees(self, maker: Maker) -> bool {
        match (self, maker) {
            (Reader::At { snapshot, .. }, Maker::Committed(at)) => at <= snapshot,
            (Reader::At { tx, .. }, Maker::Open(by)) => by == tx,
            (Reader::Latest, Maker::Committed(_)) => true,
            (Reader::Latest, Maker::Open(_)) => false,
        }
    }
}

/// One change a transaction made to a row, as it is undone.
struct Change {
    id: RowId,
    /// The tree's entry before it, if it was the transaction's own
    /// version; a committed one is the version appended to the undo store,
    /// read back from there; none for a row that was not there.
    before: Option<Vec<u8>>,
    /// Where it appended the committed version it replaced.
    appended: Option<Lsn>,
    /// The large objects the version it replaced names and its own does not (`rows/lobs/owned.rs`).
    dropped: Vec<u64>,
    /// Whether it is not a row's change but a large object's making. Then
    /// `id` is the object's.
    made: bool,
    /// The columns the version it replaced holds as its new one does, whose
    /// index entries the two share (`TableStorage::keep_entries`).
    unchanged: u64,
    /// Whether it is not a row's change but the making of a load's group.
    /// Then `id` is its first row's (`frozen/stamped.rs`).
    group: bool,
    /// Where its write left the row's entry, for its stamp (RULES.md D843).
    placed: Placed,
}

impl Change {
    /// A change of row `id`, replacing its own version `before`, or the
    /// committed one it appended at `appended`, or neither, dropping the
    /// objects `dropped`.
    fn of_row(id: RowId, before: Option<Vec<u8>>, appended: Option<Lsn>, dropped: Vec<u64>) -> Change {
        Change { id, before, appended, dropped, made: false, unchanged: 0, group: false, placed: Placed::default() }
    }
}

/// A transaction's bookkeeping in a table.
struct Open {
    snapshot: Timestamp,
    /// Its changes. The list is given the work areas to spill to only at
    /// its first change, so a transaction that only reads takes nothing the
    /// store's transactions share (RULES.md D783).
    changes: SpillList<Change>,
    spilling: Spilling,
    reads: Reads,
    /// Whether what it reads is recorded, to be checked at commit.
    checked: bool,
    /// The snapshot it read at when it first recorded a read.
    reads_since: Option<Timestamp>,
    /// Whether its writes keep what every snapshot reads
    /// (`TableStorage::preserving`). Then no commit is checked against it,
    /// nor it against any.
    preserving: bool,
    /// \[EXTENSION\] Whether it is kept validated as a branch prepared (`commit.rs`, RULES.md D3776).
    prepared: bool,
    /// The large objects it made, and those a version it wrote names
    /// (`rows/lobs/owned.rs`).
    made: Xxh3Set<u64>,
    adopted: Xxh3Set<u64>,
}

/// Where a transaction's list of changes spills.
enum Spilling {
    /// Nowhere, as it holds none yet.
    Held,
    /// To the store's work areas, from its first change on.
    ToAreas,
}

impl Open {
    /// Its changes, to push one to. From the first change on, the list
    /// spills to `versions`' work areas.
    fn changes_in(&mut self, versions: &Versions) -> &mut SpillList<Change> {
        if matches!(self.spilling, Spilling::Held) {
            self.changes = SpillList::new(versions.space());
            self.spilling = Spilling::ToAreas;
        }
        &mut self.changes
    }
}

/// A transaction validated in the table. It is kept while one could still
/// be ordered against it.
struct Validated {
    tx: TxId,
    snapshot: Timestamp,
    at: Timestamp,
    reads: Reads,
    writes: Xxh3Set<RowId>,
    /// Whether it wrote more rows than are tracked. Then they count as every row, and its writes and their rows are not kept.
    wrote_many: bool,
    /// What it changed (`reads.rs`), decoded only once a reader's
    /// conditions, regions or scans are checked against it (RULES.md D444,
    /// D448). It is none until then.
    images: Option<Images>,
}

/// What a commit made garbage, once it is past the horizon.
#[derive(Clone)]
enum Dead {
    /// A version the transaction made and then replaced itself, and the
    /// columns its successor kept (`Change::unchanged`).
    Own(RowId, Vec<u8>, u64),
    /// The committed version it replaced, in the undo store, and the
    /// columns its successor kept.
    Older(RowId, Lsn, u64),
    /// A row it deleted, whose deletion then leaves the tree.
    Deletion(RowId),
    /// The large objects a change dropped (`rows/lobs/owned.rs`), freed
    /// once no snapshot reads the version it replaced.
    Objects(Vec<u64>),
    /// A committed version appended for a change that was undone. No
    /// version in the tree refers to it, but a reader that read the undone
    /// version before it was taken out may still go back to it. It is kept
    /// apart from a commit's garbage, in `Versions::undone`.
    Undone(Lsn),
}

/// \[DESIGN\] The versions bookkeeping of a table.
pub(super) struct Versions {
    open: opens::Opens,
    validated: Mutex<Certified>,
    /// By commit timestamp, each a list that spills.
    garbage: Mutex<BTreeMap<Timestamp, SpillList<Dead>>>,
    /// The versions undone changes appended (`Dead::Undone`). Each list is
    /// filed under the newest transaction then open in the table besides
    /// the one undoing, or under `NO_TRANSACTION` if there was none. Each
    /// list spills, and is released once none of those is open.
    undone: Mutex<BTreeMap<TxId, SpillList<Dead>>>,
    /// The earliest timestamp of the garbage, and of the validated, stored
    /// under their locks (0 unknown, `u64::MAX` none). A horizon before both
    /// has nothing to collect, which every end finds without a lock.
    garbage_due: AtomicU64,
    validated_due: AtomicU64,
    /// The versions filed as garbage and not yet collected, which make a
    /// collection due however near its horizon (`due_at`).
    garbage_items: AtomicU64,
    /// Whether `undone` holds versions, which make a collection due.
    undone_waiting: AtomicBool,
    /// The latest horizon the table was collected at. No reader is before
    /// it, and what commits at or before it superseded may be gone from the
    /// undo store (`RowTable::unpinned`).
    collected: AtomicU64,
    /// The statuses of the store's writing transactions (`status.rs`).
    statuses: Arc<Statuses>,
    /// Commits whose versions here are not all stamped yet (`stamps.rs`).
    unstamped: Mutex<Vec<Unstamped>>,
    /// How many `unstamped` holds, stored under its lock, so a settle of a
    /// table with none queued takes no lock (RULES.md D870).
    queued: AtomicUsize,
    /// The most rows of a transaction's reads, or writes, tracked one by
    /// one (TRANSACTIONS.TRACKED_ROWS), and the bytes of its changes held
    /// (TRANSACTIONS.HELD_BYTES). `base` holds the store's defaults of both.
    tracked: AtomicUsize,
    held: AtomicUsize,
    base: Bounds,
    /// The database's work areas, once the store is attached.
    work: Arc<RwLock<Option<Arc<WorkAreas>>>>,
}

impl Versions {
    /// The bookkeeping of a table keeping `bounds` of its transactions,
    /// spilling to the work areas of `work`, its transactions' statuses in
    /// `statuses`, its store's.
    pub(super) fn bounded(bounds: Bounds, work: Arc<RwLock<Option<Arc<WorkAreas>>>>, statuses: Arc<Statuses>) -> Versions {
        let (tracked, held) = (AtomicUsize::new(bounds.tracked), AtomicUsize::new(bounds.held));
        Versions {
            open: opens::Opens::default(),
            validated: Mutex::default(),
            garbage: Mutex::default(),
            undone: Mutex::default(),
            garbage_due: AtomicU64::default(),
            validated_due: AtomicU64::default(),
            garbage_items: AtomicU64::default(),
            undone_waiting: AtomicBool::default(),
            collected: AtomicU64::default(),
            statuses,
            unstamped: Mutex::default(),
            queued: AtomicUsize::default(),
            tracked,
            held,
            base: bounds,
            work,
        }
    }

    /// Keeps what `desc` sets, else the store's defaults.
    pub(super) fn reconfigure(&self, desc: &TableDesc) {
        let bounds = super::options::bounds_of(desc, self.base);
        self.tracked.store(bounds.tracked, Ordering::Release);
        self.held.store(bounds.held, Ordering::Release);
    }

    fn tracked(&self) -> usize {
        self.tracked.load(Ordering::Acquire)
    }

    fn held(&self) -> usize {
        self.held.load(Ordering::Acquire)
    }

    /// Where a list of its spills.
    fn space(&self) -> ListSpace {
        let areas = self.work.read().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        // Its lists hold no value to decode, so they need no types.
        ListSpace { limit: self.held(), batch: DEFAULT_SPILL_BATCH, areas, types: TypeRegistry::default() }
    }

    /// Where a list that will never hold more than `bytes` spills. Within
    /// the bytes held it never would, so it takes none of the work areas
    /// every session shares (RULES.md D870). Else it spills as `space` says.
    fn space_within(&self, bytes: usize) -> ListSpace {
        if bytes <= self.held() { ListSpace::default() } else { self.space() }
    }
}

impl RowTable {
    /// Who made a version. A transaction committed but not yet stamped in
    /// it counts as committed (`status.rs`).
    pub(super) fn maker(&self, version: &Version<'_>) -> Maker {
        match version.maker {
            Maker::Open(by) => self.versions.statuses.committed(by).map_or(Maker::Open(by), Maker::Committed),
            committed @ Maker::Committed(_) => committed,
        }
    }

    pub(super) fn begin_open(&self, tx: TxId, snapshot: Timestamp) {
        self.seen(snapshot);
        let made = || Open {
            snapshot,
            changes: SpillList::new(ListSpace::default()),
            spilling: Spilling::Held,
            reads: Reads::default(),
            checked: true,
            reads_since: None,
            preserving: false,
            prepared: false,
            made: Xxh3Set::default(),
            adopted: Xxh3Set::default(),
        };
        self.versions.open.begin(tx, made);
    }

    /// From now, `tx` reads as `mode` says.
    pub(super) fn read_mode_of(&self, tx: TxId, mode: ReadMode) -> Result<()> {
        let opened = self.open_of(tx)?;
        self.seen(mode.snapshot);
        let mut open = lock_builtin(&opened);
        open.snapshot = open.snapshot.max(mode.snapshot);
        open.checked = mode.checked && !open.preserving;
        opened.reads_as(open.snapshot, open.checked);
        Ok(())
    }

    /// Marks `tx`'s writes as keeping what every snapshot reads, and its
    /// reads unchecked (`TableStorage::preserving`).
    pub(super) fn preserving_of(&self, tx: TxId) -> Result<()> {
        let opened = self.open_of(tx)?;
        let mut open = lock_builtin(&opened);
        open.preserving = true;
        open.checked = false;
        opened.reads_as(open.snapshot, false);
        open.reads = Reads::default();
        Ok(())
    }

    /// As `visible_from`, of a newest version read into `newest`. Its own
    /// record is borrowed, not copied, as it is what most reads see.
    pub(super) fn visible_in<'b>(&self, newest: &'b [u8], reader: Reader) -> Result<Option<Seen<'b>>> {
        let version = Version::parse(newest)?;
        if reader.sees(self.maker(&version)) {
            return Ok((!version.deleted).then_some(Seen::Borrowed(version.record)));
        }
        let Some(older) = self.undo.older(&version).map_err(|e| self.lost(e, newest, gone::Walker::Reading(reader)))? else {
            return Ok(None);
        };
        Ok(self.visible_from(older, reader)?.map(Seen::Held))
    }

    /// The record of the version of the row whose newest version is
    /// `newest` that `reader` sees, if it sees the row. It is the bytes of
    /// the walk's last version, narrowed, not copied (`undo/held.rs`).
    pub(super) fn visible_from(&self, newest: impl Into<Held>, reader: Reader) -> Result<Option<Held>> {
        let mut bytes = newest.into();
        loop {
            let older = {
                let version = Version::parse(&bytes)?;
                if reader.sees(self.maker(&version)) {
                    let record = version.record.len();
                    return Ok((!version.deleted).then(|| bytes.last(record)));
                }
                self.undo.older(&version)
            };
            let Some(older) = older.map_err(|e| self.lost(e, &bytes, gone::Walker::Reading(reader)))? else { return Ok(None) };
            bytes = older;
        }
    }
}

impl RowTable {
    /// Undoes the changes of `tx` after its first `from`, newest first.
    pub(super) fn undo_changes(&self, tx: TxId, from: usize) -> Result<()> {
        let undone = {
            let open = self.open_of(tx)?;
            let mut open = lock_builtin(&open);
            open.changes.take_from(from, &decode_change)?
        };
        for segment in undone.into_segments(true, &decode_change) {
            for change in segment?.into_iter().rev() {
                self.undo_change(tx, change)?;
            }
        }
        Ok(())
    }

    /// Undoes `change` of `tx`. The entry it replaced is put back, or the
    /// row it added is taken out.
    fn undo_change(&self, tx: TxId, change: Change) -> Result<()> {
        if change.group {
            return self.unpublish_group(tx, change.id);
        }
        if change.made {
            self.free_objects(&[change.id]);
            return Ok(());
        }
        {
            let k = key(change.id);
            let inserted = change.before.is_none() && change.appended.is_none();
            let before = match (change.before, change.appended) {
                (Some(own), _) => Some(Held::from(own)),
                (None, Some(at)) => Some(self.undo.read(at).map_err(|e| self.lost_row(e, change.id, gone::Walker::Undoing(tx)))?),
                (None, None) => None,
            };
            let replaced = if let Some(before) = &before {
                let replaced = self.tree.replace(&k, before)?;
                // Widened once put back (`rows/zones.rs`).
                self.widen_to(change.id, before)?;
                replaced
            } else {
                let deleted = self.tree.delete(&k)?;
                // Its zone narrowed by the maintenance thread (`rows/zones.rs`).
                self.zones.undone(change.id);
                deleted
            };
            if let Some(appended) = change.appended {
                self.add_undone(tx, appended);
            }
            // What is taken out is the transaction's own version, so its
            // values out of line are its own too.
            if let Some(replaced) = replaced {
                let version = Version::parse(&replaced)?;
                self.count_undone(&version, inserted);
                let put_back = before.as_deref().map(Version::parse).transpose()?.filter(|v| !v.deleted).map(|v| v.record);
                let named = if version.deleted { Vec::new() } else { self.objects(change.id, version.record)? };
                let kept = put_back.map(|record| self.objects(change.id, record)).transpose()?.unwrap_or_default();
                self.free_values(change.id, version.record);
                self.free_objects(&named.into_iter().filter(|o| !kept.contains(o)).collect::<Vec<_>>());
            }
        }
        Ok(())
    }

    /// Ends `tx` without committing it here.
    pub(super) fn end_open(&self, tx: TxId) -> Result<()> {
        let undone = self.undo_changes(tx, 0);
        // Its list's spill area goes with it, though a thread keeps it
        // (RULES.md D871).
        if let Some(ended) = self.versions.open.remove(tx) {
            ended.let_go();
        }
        lock_builtin(&self.versions.validated).retain(|v| v.tx != tx);
        self.versions.statuses.abort(tx);
        undone
    }

    /// Notes the group `tx` made, holding row `first`, to be undone with
    /// its other changes (`frozen/stamped.rs`).
    pub(super) fn note_group(&self, tx: TxId, first: RowId) -> Result<()> {
        let open = self.open_of(tx)?;
        let change = Change { group: true, ..Change::of_row(first, None, None, Vec::new()) };
        lock_builtin(&open).changes_in(&self.versions).push(change, &mut encode_change).map(drop)
    }

    /// How many changes `tx` has made. Those made from now on are begun
    /// apart, so the count is its savepoint.
    pub(super) fn changes(&self, tx: TxId) -> usize {
        self.open_of(tx).map_or(0, |open| lock_builtin(&open).changes.mark())
    }
}

impl RowTable {
    /// The newest state of row `id`, for UNIQUE. The frozen directory is
    /// held until its values out of line are fetched (RULES.md D1140).
    pub(super) fn newest_of(&self, tx: TxId, id: RowId) -> Result<Newest> {
        let _pinned = self.pinned();
        let Some(newest) = self.tree.get(&key(id))? else { return self.frozen_newest(tx, id) };
        let version = Version::parse(&newest)?;
        let decoded = |record: &[u8], deleted: bool| if deleted { Ok(None) } else { self.decode(id, record, None).map(Some) };
        let (writer, stamp) = match self.maker(&version) {
            Maker::Open(by) => (Some(by).filter(|&by| by != tx), 0),
            Maker::Committed(at) => (None, at),
        };
        let Some(by) = writer else {
            return Ok(Newest { row: decoded(version.record, version.deleted)?, pending: None, writer: None, stamp });
        };
        let pending = decoded(version.record, version.deleted)?;
        let older = self.undo.older(&version).map_err(|e| self.lost(e, &newest, gone::Walker::Reading(Reader::Latest)))?;
        let committed = older.map(|older| self.visible_from(older, Reader::Latest)).transpose()?.flatten();
        let row = committed.map(|record| self.decode(id, &record, None)).transpose()?;
        Ok(Newest { row, pending: Some(pending), writer: Some(by), stamp: 0 })
    }

    /// Of `newest_of`, the writer and the stamp alone, from the newest
    /// version's maker. No older version is read nor any row decoded, as a
    /// refused writer needs no more to decide whether to wait (RULES.md D747).
    pub(super) fn writer_of(&self, tx: TxId, id: RowId) -> Result<(Option<TxId>, Timestamp)> {
        let Some(newest) = self.tree.get(&key(id))? else { return Ok((None, 0)) };
        Ok(match self.maker(&Version::parse(&newest)?) {
            Maker::Open(by) => (Some(by).filter(|by| *by != tx), 0),
            Maker::Committed(at) => (None, at),
        })
    }

    /// Every version of row `id`, whose newest version is `newest`,
    /// committed at or before `as_of`, that a reader at or after `horizon`
    /// may read.
    pub(super) fn versions_of(
        &self,
        id: RowId,
        newest: Vec<u8>,
        (horizon, as_of): (Timestamp, Timestamp),
        columns: &[usize],
    ) -> Result<Vec<(RowId, Row)>> {
        let mut found = Vec::new();
        let mut bytes = Held::from(newest);
        loop {
            let older = {
                let version = Version::parse(&bytes)?;
                let maker = self.maker(&version);
                if let (Maker::Committed(at), false) = (maker, version.deleted)
                    && at <= as_of
                {
                    found.push((id, self.decode(id, version.record, Some(columns))?));
                }
                // The version before is read only by snapshots before this
                // one's commit; none is open before the horizon.
                let still = match maker {
                    Maker::Committed(at) => at > horizon,
                    Maker::Open(_) => true,
                };
                if still { self.undo.older(&version) } else { Ok(None) }
            };
            match older.map_err(|e| self.lost(e, &bytes, gone::Walker::Filling(horizon, as_of)))? {
                Some(older) => bytes = older,
                None => return Ok(found),
            }
        }
    }
}
