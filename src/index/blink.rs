//! \[DESIGN\] The built-in ordered index, "btree" (RULES.md D31). It is a
//! B-link tree (`engine/tree.rs`) in a pager file of a buffer pool. An
//! entry's key is the index key encoded so that its bytes sort as SQL
//! compares its values (`engine/key.rs`), then the row id, big-endian. So
//! every entry's key is unique, and a key's entries are adjacent, in row id
//! order. Its value is the hint, the page of the table's leaf the row was
//! in as the entry was written, or 0 for none. The entry's count follows,
//! one for each version holding it (`Index`). It is left out for one, so
//! the usual entry spends nothing on it. A read notes each entry's hint, and the table's read of the row
//! tries that leaf first, so a lookup by key is one descent, this tree's,
//! and a leaf read (RULES.md D500, `engine/tree/hints.rs`).
//!
//! Readers lock nothing and writers at most three nodes, as in the tree, so
//! threads search and change an index at once. An entry's count is read
//! and changed under its leaf's lock, in one descent (`BLinkTree::update`),
//! so threads changing one entry at once never lose a change.
//!
//! A probe reads the keys from its value's anchor (`engine/key.rs`) on, or
//! up to it, and checks each key's first value against the probe by SQL's
//! comparison rules, so a value not of the column's type finds exactly the
//! keys it should. A search reads a leaf at a time as its entries are
//! taken (`engine/tree/scan.rs`), forward, or backward for descending keys.
//! An estimate of a range whose keys need no check counts its entries up
//! to `SMALL_COUNT`. Past that, it takes the share of the tree between a
//! descent to each bound, times the entries (`engine/tree/estimate.rs`,
//! RULES.md D381), no fewer than it counted (D302). So a range of any size
//! is estimated in a few pages. A range whose keys are each checked is
//! counted up to `MOST_COUNTED`. Past that it is not cheap, and the planner
//! estimates from the table's statistics instead, no fewer than it
//! counted. The planner does so at once for every entry, which no count
//! tells it more of. A count finds a range's entries by their places in
//! each leaf, none copied, unless each key is to be checked.

use std::ops::Bound;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::counted::Files;
use super::stats::KeyCounts;
use super::visited;
use super::{
    BTREE_METHOD, Encoded, Entries, Index, IndexMethod, IndexSizes, Key, KeyOrder, KeyProbe, LoadKind, MOST_COUNTED, Probe, RowIds,
    SortedLoad, load_by_one,
};
use crate::disk::buffer::{BufferPool, FileId};
use crate::disk::io::Durability;
use crate::disk::pager::PageId;
use crate::engine::key::{anchor_into, encode_key, least_present};
use crate::engine::tree::{BLinkTree, Direction, LEAST_LOOKUPS, Updated, scan_of};
use crate::engine::{MEMORY_POOL_BYTES, MemoryPages};
use crate::error::{Code, Result, SqlError};
use crate::memory::{Host, MemoryBudget};
use crate::physical::parallel_rows as rows_of;
use crate::spill::{Area, WorkAreas};
use crate::stats::parts::count;
use crate::storage::RowId;
use crate::value::{CompOp, DataType, Value};

/// Bytes of a row id at the end of an entry's key.
const ROW_ID: usize = 8;
/// \[DESIGN\] The bytes an encoded key is given room for of each of its
/// values before it is written. It is an exact number's, as most keys are
/// of numbers (`engine/key.rs`), and a longer value grows the buffer.
const KEY_VALUE_ROOM: usize = 16;
/// \[DESIGN\] The most entries of a range of unchecked keys an estimate
/// counts before it takes the range's share of the tree instead. It is
/// about a leaf's, so a small range is counted exactly in a page or two.
const SMALL_COUNT: usize = 128;

/// \[DESIGN\] The built-in ordered index method, of B-link trees in one pager file.
pub struct BTreeMethod {
    /// Where its indexes are. For a method in memory, its file is made when
    /// the first index is.
    files: Files,
}

impl BTreeMethod {
    /// \[DESIGN\] The most entries an estimate counts. Past them it tells
    /// none, and the planner estimates no fewer (RULES.md D302).
    pub const MOST_COUNTED: usize = MOST_COUNTED;

    /// A method keeping its indexes in pager file `file` of `pool`.
    pub fn new(pool: Arc<BufferPool>, file: FileId) -> BTreeMethod {
        BTreeMethod { files: Files::new(pool, file) }
    }

    /// \[DESIGN\] A method keeping its indexes in memory, in a file system of
    /// its own. It is the built-in method of a database kept nowhere else. Its
    /// file is made when its first index is, so making it cannot fail.
    /// Its pool (`MEMORY_POOL_BYTES`) is reserved then, of the budget of
    /// the database it is attached to, or of its own.
    pub fn in_memory() -> BTreeMethod {
        BTreeMethod::sharing(MemoryPages::new(MEMORY_POOL_BYTES))
    }

    /// A method keeping its indexes in `memory`, which others may share.
    pub(crate) fn sharing(memory: Arc<MemoryPages>) -> BTreeMethod {
        BTreeMethod { files: Files::sharing(memory) }
    }

    /// Makes `budget` the one its pool in memory draws on, if made after.
    pub(crate) fn use_budget(&self, budget: Arc<MemoryBudget>) {
        self.files.use_budget(budget);
    }
}

impl IndexMethod for BTreeMethod {
    /// Of expressions too, each key part's value encoded as a column's is
    /// (RULES.md D92).
    fn keys_expressions(&self) -> bool {
        true
    }
    /// Of a null too, not a constraint's, so a probe of its first columns
    /// finds the rows of a null in the others (RULES.md D403).
    fn holds_nulls(&self, _columns: usize) -> bool {
        true
    }
    /// Of a temporary table's instance too, in its pages (`index/temporary.rs`).
    fn temporary_indexes(&self) -> Option<&dyn crate::index::TemporaryIndexes> {
        Some(self)
    }
    fn name(&self) -> &'static str {
        BTREE_METHOD
    }
    fn attach(&self, host: &Host) -> Result<()> {
        self.use_budget(Arc::clone(&host.memory));
        Ok(())
    }
    fn supports(&self, op: CompOp) -> bool {
        op != CompOp::Ne
    }
    /// Equal values of one or more first columns, then any operator it
    /// supports on the next.
    fn supports_prefix(&self, columns: usize, equal: usize, then: Option<CompOp>) -> bool {
        equal > 0 && equal.saturating_add(usize::from(then.is_some())) <= columns && then.is_none_or(|op| self.supports(op))
    }
    /// Equal values of any first columns, then two bounds of the next.
    fn supports_range(&self, columns: usize, equal: usize) -> bool {
        equal < columns
    }
    fn ordered(&self) -> bool {
        true
    }
    fn restores_keys(&self) -> bool {
        true
    }
    fn create(&self, columns: &[DataType]) -> Result<Box<dyn Index>> {
        let (pool, file) = self.files.get()?;
        Ok(Box::new(BLinkIndex::with(BLinkTree::create(pool, file)?, columns, KeyCounts::new())))
    }
    /// The index whose tree's meta page the locator names, with the key
    /// counts it holds.
    fn open(&self, columns: &[DataType], locator: &[u8]) -> Result<Option<Box<dyn Index>>> {
        let (meta, keys) = KeyCounts::located(locator)?;
        let (pool, file) = self.files.get()?;
        Ok(Some(Box::new(BLinkIndex::with(BLinkTree::open(pool, file, PageId(meta))?, columns, keys))))
    }
    /// Writes back every page and syncs the file.
    fn checkpoint(&self) -> Result<()> {
        let (pool, file) = self.files.get()?;
        pool.sync(file, Durability::Full)
    }
}

/// An index of the method. It holds its tree, its key's types, and whether
/// it was dropped, so its pages are freed when it goes.
struct BLinkIndex {
    tree: BLinkTree,
    types: Arc<[DataType]>,
    discarded: AtomicBool,
    /// Its distinct keys, counted as written, or by maintenance once asked
    /// for (`index/stats.rs`).
    keys: KeyCounts,
}

impl BLinkIndex {
    fn with(tree: BLinkTree, columns: &[DataType], keys: KeyCounts) -> BLinkIndex {
        BLinkIndex { tree, types: Arc::from(columns), discarded: AtomicBool::new(false), keys }
    }
}

/// A dropped index's pages are freed when the last reference to it goes,
/// so no reader of an earlier snapshot reads a page given to another use.
/// A failure cannot be reported from here. The pages are then lost to the
/// file until it is rebuilt, which costs space only.
impl Drop for BLinkIndex {
    fn drop(&mut self) {
        if self.discarded.load(Ordering::Acquire) {
            let _ = self.tree.free();
        }
    }
}

mod encoded;
mod entries;
mod loaded;
mod range;
mod sorted;
mod value;

use entries::{Borrowed, Held, Keys};
use range::{Range, after, from_after, within};
use value::{count_of, hint_for, hint_of, noted, put_value_of};

#[cold]
#[inline(never)]
fn corrupt() -> SqlError {
    SqlError::new(Code::Corrupt, "[DESIGN] an index entry is malformed")
}

/// The least key past every entry's key beginning with `prefix`. It is
/// `prefix` and then one more 0xFF byte than a row id has, so it is past
/// every row id.
fn past(prefix: &[u8]) -> Vec<u8> {
    let mut end = Vec::with_capacity(prefix.len().saturating_add(ROW_ID).saturating_add(1));
    end.extend_from_slice(prefix);
    end.resize(prefix.len().saturating_add(ROW_ID).saturating_add(1), u8::MAX);
    end
}

/// The encoded key and the row of the tree's key `entry`.
fn split(entry: &[u8]) -> Result<(&[u8], RowId)> {
    let (key, row) = entry.split_at_checked(entry.len().checked_sub(ROW_ID).ok_or_else(corrupt)?).ok_or_else(corrupt)?;
    Ok((key, <[u8; ROW_ID]>::try_from(row).map(RowId::from_be_bytes).map_err(|_| corrupt())?))
}

impl BLinkIndex {
    /// The encoded key of `key`.
    fn prefix(&self, key: &Key) -> Result<Vec<u8>> {
        // Room for its values and a row id after them, so neither it nor
        // the entry made of it grows as it is written.
        let mut out = Vec::with_capacity(key.0.len().saturating_mul(KEY_VALUE_ROOM).saturating_add(ROW_ID).saturating_add(1));
        encode_key(&key.0, &self.types, &mut out)?;
        Ok(out)
    }

    /// The tree's key of the entry of `row` under `key`; refused if the
    /// entry would not fit a node.
    fn entry(&self, key: &Key, row: RowId) -> Result<Vec<u8>> {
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

    /// The keys `probe` reads, a superset of those it selects, exact if
    /// the probe's values are of their columns' types. None for a
    /// comparison with NULL, which is never true [X3.135-1986 §5.11 GR2],
    /// and for a probe no range of keys answers.
    fn range(&self, probe: &Probe) -> Option<Range> {
        if !cut_probe(probe) {
            return None;
        }
        match probe {
            Probe::All => Some(Range::all(false)),
            Probe::Predicate { .. } | Probe::Xml(_) => None,
            Probe::Columns(_) => Some(Range::all(true)),
            Probe::Compare { op, value } => self.prefix_range(&[], Some((*op, value))),
            Probe::Prefix { equal, then } => self.prefix_range(equal, then.as_ref().map(|(op, v)| (*op, v))),
            // From where the lower bound's keys begin to where the upper
            // bound's end.
            Probe::Range { equal, low, high } => {
                let from = self.prefix_range(equal, Some((low.0, &low.1)))?;
                let to = self.prefix_range(equal, Some((high.0, &high.1)))?;
                Some(Range { lower: from.lower, upper: to.upper, checked: from.checked || to.checked })
            }
        }
    }

    /// The keys whose first values are `equal`, then whose next compares
    /// by `then`. Each value is placed by its anchor (`engine/key.rs`). A
    /// value not of its column's type makes the keys read be checked.
    fn prefix_range(&self, equal: &[Value], then: Option<(CompOp, &Value)>) -> Option<Range> {
        if equal.iter().any(Value::is_null) || then.is_some_and(|(_, v)| v.is_null()) {
            return None;
        }
        // Each anchor's key written after the last, in one buffer, with
        // room for an entry's row id, so a scan that bounds itself past the
        // entries it took writes their key in it and grows none (RULES.md
        // D2908).
        let (mut prefix, mut checked) = (Vec::with_capacity(bound_room(equal.len())), false);
        for (value, data_type) in equal.iter().zip(self.types.iter()) {
            let Some(exact) = anchor_into(value, data_type, &mut prefix) else { return Some(Range::all(true)) };
            checked |= !exact;
        }
        let Some((op, value)) = then else { return Some(within(prefix, checked)) };
        let mut key = Vec::with_capacity(bound_room(equal.len().saturating_add(1)));
        key.extend_from_slice(&prefix);
        let at = self.types.get(equal.len()).and_then(|t| anchor_into(value, t, &mut key));
        let Some(exact) = at else { return Some(within(prefix, true)) };
        let (lower, upper) = match (op, exact) {
            // The anchor's own entries, those equal to the value if it is exact.
            (CompOp::Eq, _) => {
                let upper = after(&key);
                (Bound::Included(key), upper)
            }
            // From the first value not null. A key with a null there, of an
            // index that holds them, is less than every value's.
            (CompOp::Lt, true) => (Bound::Included(least_present(&prefix)), Bound::Excluded(key)),
            (CompOp::Lt | CompOp::Le, _) => (Bound::Included(least_present(&prefix)), after(&key)),
            (CompOp::Gt, true) => (from_after(&key)?, after(&prefix)),
            (CompOp::Gt | CompOp::Ge, _) => (Bound::Included(key), after(&prefix)),
            (CompOp::Ne, _) => return Some(within(prefix, true)),
        };
        Some(Range { lower, upper, checked: checked || !exact })
    }
}

/// The bytes a bound of the first `values` values of a key is given room
/// for, those values' and an entry's row id after them (RULES.md D2908).
fn bound_room(values: usize) -> usize {
    values.saturating_mul(KEY_VALUE_ROOM).saturating_add(ROW_ID).saturating_add(1)
}

/// \[DESIGN\] (RULES.md D1570) Whether a range of a B-link index's keys
/// answers a probe of `probe`'s kind, so its index cuts it. A function's
/// call and an XML query are no range of keys. It is of the kind alone, as
/// EXPLAIN shows the cut before the read (`index::scan_cut_order`).
pub(super) fn cut_probe(probe: &Probe) -> bool {
    match probe {
        Probe::All | Probe::Columns(_) | Probe::Compare { .. } | Probe::Prefix { .. } | Probe::Range { .. } => true,
        Probe::Predicate { .. } | Probe::Xml(_) => false,
    }
}

impl Index for BLinkIndex {
    fn insert(&self, key: Key, row: RowId) -> Result<()> {
        self.insert_alone(key, row).map(drop)
    }

    /// Alone if the entries beside its place in its leaf are of other keys
    /// (`BLinkTree::update_alone`). An entry of another row under the key
    /// would be beside it, because entries are in key order, then row id.
    fn insert_alone(&self, key: Key, row: RowId) -> Result<bool> {
        self.insert_from(&key, row, true)
    }

    /// A scan from its first key on finds no entry.
    fn holds_none(&self) -> bool {
        self.tree.scan(Bound::Unbounded, Bound::Unbounded, Direction::Forward).next().is_none()
    }

    /// Encoded from `key` as it is held; alone or not, its tree finds it.
    fn insert_from(&self, key: &Key, row: RowId, _alone: bool) -> Result<bool> {
        let entry = self.entry(key, row)?;
        // The key's bytes are the same for equal keys (`engine/key.rs`).
        let prefix = entry.len().saturating_sub(ROW_ID);
        self.keys.added(entry.get(..prefix).unwrap_or_default());
        // Its value written where its tree keeps one (RULES.md D865).
        self.tree.update_alone_into(&entry, prefix, |old, into| {
            let count = old.map_or(Ok(0), count_of)?;
            put_value_of(into, count.saturating_add(1), hint_for(row, old)?);
            Ok(Updated::Put)
        })
    }

    /// Each written in key order, a leaf's run at a time (RULES.md D1235).
    fn insert_sorted(&self, entries: &[(Key, RowId)], _alone: bool) -> Result<Vec<bool>> {
        self.sorted(entries)
    }

    /// Built whole, of its records sorted in a spill area of `work`
    /// (`blink/loaded.rs`).
    fn load(&self, entries: &mut dyn Iterator<Item = Result<(Key, RowId)>>, work: (&WorkAreas, Area)) -> Result<()> {
        load_by_one(self, entries, (LoadKind::Whole, work))
    }

    /// Of either kind, beside writers as a run of sorted inserts.
    fn sorted_load(&self, _kind: LoadKind) -> Option<&dyn SortedLoad> {
        Some(self)
    }

    /// Of the entry where it lies, its count kept (`blink/value.rs`).
    fn rehint(&self, key: &Key, row: RowId) -> Result<()> {
        self.rehinted(key, row)
    }

    fn remove(&self, key: &Key, row: RowId) -> Result<()> {
        // Counted only if there. A load's entries held back are undone though never inserted (RULES.md D532).
        let mut found = false;
        self.tree.update_alone_into(&self.entry(key, row)?, 0, |old, into| {
            found = old.is_some();
            Ok(match old.map(|v| Ok::<_, SqlError>((count_of(v)?, hint_of(v)?))).transpose()? {
                None => Updated::Keep,
                Some((0 | 1, _)) => Updated::Remove,
                Some((n, hint)) => {
                    put_value_of(into, n.saturating_sub(1), hint);
                    Updated::Put
                }
            })
        })?;
        if found {
            self.keys.removed();
        }
        Ok(())
    }

    fn rows(&self, key: &Key) -> Result<Vec<RowId>> {
        let prefix = self.prefix(key)?;
        let end = past(&prefix);
        let scan = self.tree.scan(Bound::Included(&prefix), Bound::Excluded(&end), Direction::Forward);
        let found: Vec<RowId> =
            scan.map(|entry| entry.and_then(|(found, value)| noted(split(&found)?.1, &value))).collect::<Result<_>>()?;
        visited(found.len());
        Ok(found)
    }

    /// One look up of the entry.
    fn holds_one(&self) -> bool {
        true
    }
    /// One look up of the entry, as entries are in key order, then row id.
    /// A key too long for an entry has none.
    fn holds(&self, key: &Key, row: RowId) -> Result<bool> {
        let mut entry = self.prefix(key)?;
        entry.extend_from_slice(&row.to_be_bytes());
        visited(1);
        Ok(entry.len() <= self.tree.max_key() && self.tree.get(&entry)?.is_some())
    }

    /// Every count of the entry, taken in one descent. A key too long for
    /// an entry has none, as `holds` finds.
    fn remove_every(&self, key: &Key, row: RowId) -> Result<Option<bool>> {
        let mut entry = self.prefix(key)?;
        entry.extend_from_slice(&row.to_be_bytes());
        if entry.len() > self.tree.max_key() {
            return Ok(Some(false));
        }
        let mut counted = 0_u32;
        self.tree.update_alone_into(&entry, 0, |old, _| {
            counted = old.map(count_of).transpose()?.map_or(0, |n| n.max(1));
            Ok(if old.is_some() { Updated::Remove } else { Updated::Keep })
        })?;
        (0..counted).for_each(|_| self.keys.removed());
        Ok(Some(counted > 0))
    }

    /// Its tree's taking out of leaves, held back.
    fn hold_shape(&self) -> bool {
        self.tree.hold_taking_out();
        true
    }

    fn reshape_held(&self, threads: usize) -> Result<()> {
        self.tree.take_out_held(threads)
    }

    /// The key's entries, adjacent in the tree, read a leaf at a time as
    /// they are taken, as a search's are.
    fn key_rows(self: Arc<Self>, key: &Key) -> RowIds {
        let prefix = match self.prefix(key) {
            Ok(prefix) => prefix,
            Err(e) => return Box::new(std::iter::once(Err(e))),
        };
        let end = past(&prefix);
        let scan = scan_of(Held(Arc::clone(&self)), Bound::Included(&prefix), Bound::Excluded(&end), Direction::Forward);
        Box::new(scan.map(|entry| entry.and_then(|(found, value)| noted(split(&found)?.1, &value))))
    }

    fn estimate(&self, probe: &Probe) -> Option<usize> {
        if matches!(probe, Probe::All | Probe::Predicate { .. } | Probe::Xml(_)) {
            return None;
        }
        let range = self.range(probe);
        if let Some(r) = range.as_ref().filter(|r| !r.checked) {
            let (lower, upper) = (r.lower.as_ref().map(Vec::as_slice), r.upper.as_ref().map(Vec::as_slice));
            if let Some(counted) = scan_of(&self.tree, lower, upper, Direction::Forward).counted(SMALL_COUNT).ok()? {
                return Some(counted);
            }
            let share = self.tree.range_share(lower, upper).ok()?;
            let entries = self.keys.entries().map(|n| share * count(n))?;
            return Some(rows_of(entries).max(SMALL_COUNT.saturating_add(1)));
        }
        let mut counted = 0_usize;
        for entry in self.entries(Borrowed(&self.tree, &self.types), probe, (false, Direction::Forward)) {
            entry.ok()?;
            counted = counted.saturating_add(1);
            if counted > MOST_COUNTED {
                return None;
            }
        }
        Some(counted)
    }

    /// Every entry's key, counted. Of an index opened, it is known once
    /// maintenance has made its pass (`index/stats.rs`).
    fn distinct_keys(&self) -> Option<f64> {
        self.keys.distinct()
    }
    /// Its entries, once counted, and its tree's levels (RULES.md D522).
    fn sizes(&self) -> IndexSizes {
        IndexSizes { entries: self.keys.entries(), height: self.tree.height().ok().map(u64::from), bytes: None }
    }

    /// A pass over its keys, once asked for.
    fn maintenance_due(&self) -> bool {
        self.keys.due()
    }

    /// The pass over every entry's key, if due.
    fn maintain(&self) -> Result<bool> {
        self.keys.count(|| {
            let all = self.tree.scan(Bound::Unbounded, Bound::Unbounded, Direction::Forward);
            Ok(Box::new(all.map(|e| e.and_then(|(entry, _)| split(&entry).map(|(key, _)| key.to_vec())))))
        })
    }

    /// A descent, its levels the tree's.
    fn probe_pages(&self, probe: &Probe) -> Option<f64> {
        if matches!(probe, Probe::Predicate { .. } | Probe::Xml(_)) {
            return None;
        }
        self.tree.height().ok().map(f64::from)
    }

    /// As its tree's lookups by key missed, once it has counted
    /// `LEAST_LOOKUPS`. Before that, its leaf is missed as often as the pool
    /// has no frames for its file's pages.
    fn probe_missed(&self) -> Option<f64> {
        Some(self.tree.missed_pages(LEAST_LOOKUPS).unwrap_or_else(|| self.tree.unheld_share()))
    }

    fn discard(&self) {
        self.discarded.store(true, Ordering::Release);
    }

    /// Its tree's meta page, and its key counts (`index/stats.rs`).
    fn locator(&self) -> Vec<u8> {
        self.keys.locator(self.tree.meta().0)
    }

    /// Read a leaf at a time (`engine/tree/scan.rs`), backward for
    /// descending keys.
    // Every record of its tree.
    #[cfg(any(test, feature = "test-hooks"))]
    fn contents(self: Arc<Self>) -> Result<super::Contents> {
        super::contents::of_tree(&self.tree)
    }
    fn search(self: Arc<Self>, probe: &Probe, order: KeyOrder) -> Entries {
        if matches!(probe, Probe::Predicate { .. } | Probe::Xml(_)) {
            let refused = SqlError::new(Code::Unsupported, "[EXTENSION] btree does not support function or XML lookups");
            return Box::new(std::iter::once(Err(refused)));
        }
        let direction = match order {
            KeyOrder::Ascending => Direction::Forward,
            KeyOrder::Descending => Direction::Backward,
        };
        // The index moved into what the search holds, its count not moved.
        let range = self.range(probe);
        Box::new(Keys(Self::entries_within(Held(self), (probe, range), (true, direction))))
    }

    /// Its tree's (`BLinkTree::pin`).
    fn pin(&self) -> Option<crate::engine::tree::Pinned<'_>> {
        Some(self.tree.pin())
    }

    /// By its tree's keys (`encoded.rs`).
    fn key_probe(&self) -> Option<&dyn KeyProbe> {
        Some(self)
    }

    /// Its keys as its tree holds them, of a range no key of which is
    /// checked (`encoded.rs`).
    fn search_encoded(self: Arc<Self>, probe: &Probe, order: KeyOrder) -> Option<Encoded> {
        encoded::searched(self, probe, order)
    }

    /// Its tree's inner keys within its range, up to about `most` parts.
    fn cuts(&self, probe: &Probe, most: usize) -> Option<Vec<Vec<u8>>> {
        self.cut_keys(&self.range(probe)?, most).ok()
    }

    /// Its range's parts, cut at `cuts`, each read as `search` reads, a
    /// leaf at a time.
    fn ranges_at(self: Arc<Self>, probe: &Probe, cuts: &[Vec<u8>]) -> Option<Vec<Entries>> {
        let parts = range::cut_at(self.range(probe)?, cuts)?;
        let each = parts.into_iter().map(|part| -> Entries {
            Box::new(Keys(Self::entries_within(Held(Arc::clone(&self)), (probe, Some(part)), (true, Direction::Forward))))
        });
        Some(each.collect())
    }
}

// Unit tests of probes of every operator, with values of the column's type
// and not, counts of entries, estimates, and refusals (RULES.md R-TEST-1,
// R-TEST-2).
#[cfg(test)]
mod tests;
