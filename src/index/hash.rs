//! \[DESIGN\] The built-in hash index method, "hash". Each index is a linear
//! hash table in pages (`engine/hash.rs`), for equality of its whole key.
//! The indexes of a database kept in a directory are in its data file,
//! beside its tables and B-link trees, so they are reopened and
//! checkpointed with them; those of a database kept nowhere else are in a
//! file in memory.
//!
//! An entry is the encoded key (`engine/key.rs`), under which values equal
//! by the [X3.135-1986 §5.11] comparison rules are the same bytes, and its
//! row id as value. A (key, row) pair inserted twice is two entries, and a
//! remove takes back one. A probe value of its column's type is looked up
//! by its key. One not exactly of it, such as a number of a finer scale or
//! a string longer than the column, is looked up by its anchor, and each
//! entry found is checked. One of another kind is checked against every
//! entry, a bucket at a time as the entries are taken (`engine/hash/scan.rs`).
//!
//! A key whose entries outgrow a page keeps them in a B-link tree its
//! bucket names, of its rows in order (RULES.md D2751). So whether a row
//! has an entry under a key is one look up of the bucket and one seek of
//! the tree, and so is a remove, however many rows share the key.
//!
//! A key's entries are read as they are taken, a page of its chain at a
//! time, then its tree's, the table's shape held meanwhile
//! (`HashTable::values`). So a key
//! of more rows than memory holds is read whole, for a probe, a
//! referential search, and a UNIQUE check alike. Its pairs inserted twice
//! are given once, because the rows given are kept in a set that spills
//! past `ONCE_BYTES` to a work area of the database's (`SpillMap`, RULES.md
//! D38). A planner's estimate counts a key's entries up to
//! `COUNTED_ENTRIES`. Past that it is not known cheaply, and the planner
//! takes its own, of the keys counted (`index/stats.rs`).

mod cut;
pub(in crate::index) use cut::cut_probe;

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};

use super::counted::Files;
use super::stats::KeyCounts;
use super::visited;
use super::{Entries, HASH_METHOD, Index, IndexMethod, IndexSizes, Key, KeyOrder, Probe, RowIds};
use crate::disk::buffer::{BufferPool, FileId};
use crate::disk::io::Durability;
use crate::disk::pager::PageId;
use crate::engine::hash::HashTable;
use crate::engine::key::{anchor, decode_key, encode_key};
use crate::engine::{MEMORY_POOL_BYTES, MemoryPages};
use crate::error::{Code, Result, SqlError};
use crate::memory::{Host, MemoryBudget};
use crate::spill::map::SpillMap;
use crate::spill::{DEFAULT_SPILL_BATCH, ListSpace, WORK_FLOOR, WorkAreas};
use crate::storage::RowId;
use crate::sync::lock_builtin;
use crate::value::{CompOp, DataType, Value};

/// Bytes of a row id, an entry's value.
const ROW_ID: usize = 8;

/// \[DESIGN\] The bytes of the rows of a key given, held to give each once,
/// before they spill to a work area. It is an operator's own by default
/// (`spill::WORK_FLOOR`).
const ONCE_BYTES: usize = WORK_FLOOR;

/// \[DESIGN\] How many of a key's entries a planner's estimate counts
/// before it leaves the estimate to the planner's statistics.
const COUNTED_ENTRIES: usize = 4_096;

/// The database's work areas, once the method is attached to it. The rows
/// of a key given spill there.
type Work = Arc<Mutex<Option<Arc<WorkAreas>>>>;

/// \[DESIGN\] The built-in hash index method: hash tables in one pager
/// file of a buffer pool.
pub struct HashMethod {
    /// Where its indexes are. For a method in memory, its file is made when
    /// the first index is.
    files: Files,
    /// Its indexes not yet dropped, whose counts a close writes to their
    /// meta pages.
    tables: Mutex<Vec<Weak<HashTable>>>,
    /// The work areas of the database it is attached to, shared with its
    /// indexes.
    work: Work,
}

impl HashMethod {
    /// A method keeping its indexes in pager file `file` of `pool`.
    pub fn new(pool: Arc<BufferPool>, file: FileId) -> HashMethod {
        HashMethod { files: Files::new(pool, file), tables: Mutex::new(Vec::new()), work: Work::default() }
    }

    /// \[DESIGN\] A method keeping its indexes in memory, in a file system of
    /// its own. It is the built-in method of a database kept nowhere else.
    /// Its file is made when its first index is, so making it cannot fail.
    /// Its pool (`MEMORY_POOL_BYTES`) is reserved then, of the budget of the
    /// database it is attached to, or of its own.
    pub fn in_memory() -> HashMethod {
        HashMethod::sharing(MemoryPages::new(MEMORY_POOL_BYTES))
    }

    /// A method keeping its indexes in `memory`, which others may share.
    pub(crate) fn sharing(memory: Arc<MemoryPages>) -> HashMethod {
        HashMethod { files: Files::sharing(memory), tables: Mutex::new(Vec::new()), work: Work::default() }
    }

    /// Makes `budget` the one its pool in memory draws on, if made after.
    pub(crate) fn use_budget(&self, budget: Arc<MemoryBudget>) {
        self.files.use_budget(budget);
    }

    /// `table` as an index on columns of `types`, its keys counted by
    /// `keys`, kept for checkpoints.
    fn index(&self, (table, keys): (HashTable, KeyCounts), types: &[DataType]) -> Box<dyn Index> {
        let table = Arc::new(table);
        let mut tables = lock_builtin(&self.tables);
        tables.retain(|t| t.strong_count() > 0);
        tables.push(Arc::downgrade(&table));
        Box::new(HashIndex { table, types: types.to_vec(), discarded: AtomicBool::new(false), keys, work: Arc::clone(&self.work) })
    }
}

impl IndexMethod for HashMethod {
    /// Of expressions too, each key part's value encoded as a column's is
    /// (RULES.md D92).
    fn keys_expressions(&self) -> bool {
        true
    }
    /// Of a temporary table's instance too, in its pages (`index/temporary.rs`).
    fn temporary_indexes(&self) -> Option<&dyn crate::index::TemporaryIndexes> {
        Some(self)
    }
    fn name(&self) -> &'static str {
        HASH_METHOD
    }
    fn attach(&self, host: &Host) -> Result<()> {
        self.use_budget(Arc::clone(&host.memory));
        *lock_builtin(&self.work) = Some(Arc::clone(&host.work));
        Ok(())
    }
    fn supports(&self, op: CompOp) -> bool {
        op == CompOp::Eq
    }
    fn restores_keys(&self) -> bool {
        true
    }
    /// The whole key's equality only.
    fn supports_prefix(&self, columns: usize, equal: usize, then: Option<CompOp>) -> bool {
        equal == columns && then.is_none()
    }
    fn create(&self, columns: &[DataType]) -> Result<Box<dyn Index>> {
        let (pool, file) = self.files.get()?;
        Ok(self.index((HashTable::create(pool, file)?.of_rows(), KeyCounts::new()), columns))
    }
    /// The index whose table's meta page the locator names, counting the
    /// entries and the keys it holds (`HashIndex::locator`).
    fn open(&self, columns: &[DataType], locator: &[u8]) -> Result<Option<Box<dyn Index>>> {
        let u64_at = |at: usize| locator.get(at..at.saturating_add(8)).and_then(|b| b.try_into().ok()).map(u64::from_le_bytes);
        let (Some(entries), Some(bytes), Some(located)) = (u64_at(0), u64_at(8), locator.get(16..)) else {
            return Err(SqlError::new(Code::Corrupt, "[DESIGN] a hash index's locator is malformed".to_owned()));
        };
        let (meta, keys) = KeyCounts::located(located)?;
        let (pool, file) = self.files.get()?;
        let table = HashTable::open(pool, file, PageId(meta))?.of_rows().counted((entries, bytes));
        Ok(Some(self.index((table, keys), columns)))
    }
    /// Writes each index's counts, then writes back every page and syncs
    /// the file.
    fn checkpoint(&self) -> Result<()> {
        let tables: Vec<Arc<HashTable>> = lock_builtin(&self.tables).iter().filter_map(Weak::upgrade).collect();
        tables.iter().try_for_each(|t| t.persist())?;
        let (pool, file) = self.files.get()?;
        pool.sync(file, Durability::Full)
    }
}

#[cold]
#[inline(never)]
fn corrupt() -> SqlError {
    SqlError::new(Code::Corrupt, "[DESIGN] a hash index entry is malformed")
}

/// The row of an entry's value.
fn row_of(value: &[u8]) -> Result<RowId> {
    <[u8; ROW_ID]>::try_from(value).map(RowId::from_be_bytes).map_err(|_| corrupt())
}

/// The rows of `values`, a key's entries' values, each once, as they are
/// taken. Those given are kept in a set that spills in `space`.
fn once_each(values: impl Iterator<Item = Result<Vec<u8>>> + Send + 'static, space: ListSpace) -> RowIds {
    let mut given = SpillMap::new(space);
    Box::new(values.filter_map(move |value| {
        let first = value.and_then(|v| {
            if given.contains(&v)? {
                return Ok(None);
            }
            given.insert(&v, &[])?;
            row_of(&v).map(Some)
        });
        first.transpose()
    }))
}

/// An index of the method. It holds its table, its key's types, and whether
/// it was dropped, so its pages are freed when it goes.
struct HashIndex {
    table: Arc<HashTable>,
    types: Vec<DataType>,
    discarded: AtomicBool,
    /// Its distinct keys, counted as written, or by maintenance once asked
    /// for (`index/stats.rs`).
    keys: KeyCounts,
    /// Where the rows of a key given spill (`ONCE_BYTES`).
    work: Work,
}

/// A dropped index's pages are freed when the last reference to it goes,
/// so no reader of an earlier snapshot reads a page given to another use.
/// A failure cannot be reported from here. The pages are then lost to the
/// file until it is rebuilt, which costs space only.
impl Drop for HashIndex {
    fn drop(&mut self) {
        if self.discarded.load(Ordering::Acquire) {
            let _ = self.table.free();
        }
    }
}

/// Where a probe looks. It looks under one key, its entries checked against
/// it if `checked`, or at every entry, each checked, or nowhere.
enum Lookup {
    Key { key: Vec<u8>, checked: bool },
    Every,
    Nothing,
}

impl HashIndex {
    /// The encoded key of `key`.
    fn encoded(&self, key: &Key) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        encode_key(&key.0, &self.types, &mut out)?;
        if out.len().saturating_add(ROW_ID) > self.table.max_entry() {
            return Err(SqlError::new(
                Code::Unsupported,
                format!(
                    "[DESIGN] an index entry of {} bytes is longer than the limit of {} bytes for this database's page size; a database created with a larger STORAGE.PAGE_BYTES holds longer entries",
                    out.len().saturating_add(ROW_ID),
                    self.table.max_entry()
                ),
            ));
        }
        Ok(out)
    }

    /// Where `probe` looks. It is the key of its values, each placed by its
    /// anchor. It is nowhere for a comparison with NULL, which is never true
    /// [X3.135-1986 §5.11 GR2].
    fn lookup(&self, probe: &Probe) -> Lookup {
        let values: &[Value] = match probe {
            Probe::All | Probe::Columns(_) => return Lookup::Every,
            Probe::Predicate { .. } | Probe::Xml(_) => return Lookup::Nothing,
            Probe::Compare { value, .. } => std::slice::from_ref(value),
            Probe::Prefix { equal, .. } | Probe::Range { equal, .. } => equal,
        };
        if values.iter().any(Value::is_null) {
            return Lookup::Nothing;
        }
        let (mut key, mut checked) = (Vec::new(), false);
        for (value, data_type) in values.iter().zip(&self.types) {
            let Some(at) = anchor(value, data_type) else { return Lookup::Every };
            checked |= !at.exact;
            key.extend(at.key);
        }
        Lookup::Key { key, checked }
    }

    /// The rows of the entries under `key`, encoded, each once, as they
    /// are read (`once_each`).
    fn rows_of(&self, key: &[u8]) -> RowIds {
        let areas = lock_builtin(&self.work).clone();
        let space = ListSpace { limit: ONCE_BYTES, batch: DEFAULT_SPILL_BATCH, areas, types: crate::value::types::TypeRegistry::default() };
        once_each(self.table.values(key), space)
    }

    /// Whether `key`, encoded, answers `probe`. It is checked if `checked`,
    /// its values placed by their anchors, not exactly of their columns' types.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if the key does not decode.
    fn answers(&self, key: &[u8], checked: bool, probe: &Probe) -> Result<Option<Key>> {
        let decoded = Key(decode_key(key, &self.types)?);
        Ok((!checked || probe.answers(&decoded.0)).then_some(decoded))
    }

    /// How many entries `key`, encoded, has, counted to `COUNTED_ENTRIES`.
    /// Past that it is not known cheaply, so the planner takes its own
    /// estimate of a key's rows, its table's over the keys counted (RULES.md D35).
    fn counted(&self, key: &[u8]) -> Option<usize> {
        let mut counted = 0_usize;
        for value in self.table.values(key) {
            value.ok()?;
            counted = counted.saturating_add(1);
            if counted > COUNTED_ENTRIES {
                return None;
            }
        }
        Some(counted)
    }
}

/// The (key, row) pairs of `bucket` that answer `probe`, each once (a
/// pair's entries are all in its key's bucket), their keys decoded as
/// `types` say.
fn answering(bucket: Vec<(Vec<u8>, Vec<u8>)>, types: &[DataType], probe: &Probe) -> Result<Vec<(Key, RowId)>> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for (k, v) in bucket {
        let row = row_of(&v)?;
        if !seen.insert((row, k.clone())) {
            continue;
        }
        let key = Key(decode_key(&k, types)?);
        // Every entry, unchecked, only for `Probe::All`.
        if matches!(probe, Probe::All) || probe.answers(&key.0) {
            out.push((key, row));
        }
    }
    Ok(out)
}

impl Index for HashIndex {
    fn insert(&self, key: Key, row: RowId) -> Result<()> {
        let encoded = self.encoded(&key)?;
        let value = row.to_be_bytes();
        let inserted = self.table.insert(&encoded, &value);
        // Counted only if held. An insert can fail before its entry is
        // added, or after it, as the table grows.
        if inserted.is_ok() || self.table.get(&encoded).is_ok_and(|held| held.iter().any(|v| *v == value)) {
            self.keys.added(&encoded);
        }
        inserted
    }

    /// Counted only if there, because a scan may have taken an entry back
    /// before its collection comes to it (RULES.md D837).
    fn remove(&self, key: &Key, row: RowId) -> Result<()> {
        if self.table.remove(&self.encoded(key)?, &row.to_be_bytes())? {
            self.keys.removed();
        }
        Ok(())
    }

    /// Every entry's key, counted. For an index opened it is known once
    /// maintenance has made its pass (`index/stats.rs`).
    fn distinct_keys(&self) -> Option<f64> {
        self.keys.distinct()
    }
    /// Its entries, once counted (RULES.md D522).
    fn sizes(&self) -> IndexSizes {
        IndexSizes { entries: self.keys.entries(), ..IndexSizes::default() }
    }

    /// A pass over its keys, once asked for.
    fn maintenance_due(&self) -> bool {
        self.keys.due()
    }

    /// The pass over every entry's key as encoded, if due. Equal keys are
    /// equal bytes, as the table finds them by.
    fn maintain(&self) -> Result<bool> {
        self.keys.count(|| Ok(Box::new(self.table.keys())))
    }

    /// A lookup reads its key's bucket, and a probe of every entry each bucket.
    fn probe_pages(&self, probe: &Probe) -> Option<f64> {
        if matches!(probe, Probe::Predicate { .. }) {
            return None;
        }
        match self.lookup(probe) {
            Lookup::Nothing => Some(0.0_f64),
            Lookup::Key { .. } => Some(1.0_f64),
            Lookup::Every => u32::try_from(self.table.buckets()).ok().map(f64::from),
        }
    }

    /// Its table's shape, held.
    fn hold_shape(&self) -> bool {
        self.table.hold_shape();
        true
    }

    /// Its buckets merged back on this thread, one after another.
    fn reshape_held(&self, _threads: usize) -> Result<()> {
        self.table.reshape_held()
    }

    /// One look up of the bucket, then one seek of the key's tree.
    fn holds_one(&self) -> bool {
        true
    }

    /// The key's entries in its bucket are compared with the row, no more
    /// than two pages of them, and the row is sought in the key's tree if
    /// it has one (RULES.md D2751). Nothing of them is gathered or spilled.
    /// It keeps the default of `remove_every`, as a removal latches each
    /// page of the chain it reads for writing, so a removal past the last
    /// entry would have the whole chain written back (RULES.md D1497).
    fn holds(&self, key: &Key, row: RowId) -> Result<bool> {
        let (held, compared) = self.table.contains(&self.encoded(key)?, &row.to_be_bytes())?;
        visited(compared);
        Ok(held)
    }

    /// The key's entries, in its bucket's chain and its tree, each row
    /// once, as `key_rows` gives them, gathered.
    fn rows(&self, key: &Key) -> Result<Vec<RowId>> {
        let rows: Vec<RowId> = self.rows_of(&self.encoded(key)?).collect::<Result<_>>()?;
        visited(rows.len());
        Ok(rows)
    }

    /// The key's entries, a page of its chain at a time, then its tree's,
    /// each row once.
    fn key_rows(self: Arc<Self>, key: &Key) -> RowIds {
        let rows = match self.encoded(key) {
            Ok(encoded) => self.rows_of(&encoded),
            Err(e) => Box::new(std::iter::once(Err(e))),
        };
        // The index frees its pages when dropped, so the rows hold the index,
        // not its table alone.
        Box::new(rows.inspect(move |_| {
            let _rows_owner = &self;
        }))
    }

    /// For one key it is a lookup, its entries counted (`counted`), pairs
    /// inserted twice counted twice, and not known past a bound. For every
    /// row it is every entry's count. It is not known for a probe that
    /// checks every entry.
    fn estimate(&self, probe: &Probe) -> Option<usize> {
        if matches!(probe, Probe::Predicate { .. }) {
            return None;
        }
        match self.lookup(probe) {
            Lookup::Nothing => Some(0),
            Lookup::Key { key, checked } => match self.answers(&key, checked, probe).ok()? {
                Some(_) => self.counted(&key),
                None => Some(0),
            },
            // Only `Probe::All` is answered by every entry unchecked.
            Lookup::Every => matches!(probe, Probe::All).then(|| usize::try_from(self.table.len()).ok()).flatten(),
        }
    }

    /// One key's entries, a lookup, a page at a time, or every entry, a
    /// bucket at a time, the table's shape held meanwhile
    /// (`engine/hash/scan.rs`). They come in no order, because `order` is
    /// not asked of a method not ordered.
    fn search(self: Arc<Self>, probe: &Probe, _order: KeyOrder) -> Entries {
        if matches!(probe, Probe::Predicate { .. }) {
            return Box::new(std::iter::once(Err(SqlError::new(Code::Unsupported, "[EXTENSION] hash does not support function lookups"))));
        }
        let entries: Entries = match self.lookup(probe) {
            Lookup::Nothing => Box::new(std::iter::empty()),
            Lookup::Key { key, checked } => match self.answers(&key, checked, probe) {
                Ok(Some(decoded)) => Box::new(self.rows_of(&key).map(move |row| row.map(|r| (decoded.clone(), r)))),
                Ok(None) => Box::new(std::iter::empty()),
                Err(e) => Box::new(std::iter::once(Err(e))),
            },
            Lookup::Every => {
                let (types, probe) = (self.types.clone(), probe.clone());
                let buckets = Arc::clone(&self.table).scan();
                Box::new(buckets.flat_map(move |bucket| match bucket.and_then(|b| answering(b, &types, &probe)) {
                    Ok(found) => found.into_iter().map(Ok).collect::<Vec<_>>(),
                    Err(e) => vec![Err(e)],
                }))
            }
        };
        // A cursor may outlive the catalog snapshot that opened this index.
        Box::new(entries.inspect(move |_| {
            let _entries_owner = &self;
        }))
    }

    /// Its table's entries and their bytes, u64 each, little-endian, then
    /// its meta page and its key counts (`index/stats.rs`). A checkpoint
    /// takes it with its pages, under the gate, so an index opened from the
    /// checkpoint counts what those pages hold. Its meta page's counts are
    /// written only as it grows or shrinks, and at a close.
    fn locator(&self) -> Vec<u8> {
        let (entries, bytes) = self.table.counts();
        [entries.to_le_bytes().as_slice(), &bytes.to_le_bytes(), &self.keys.locator(self.table.meta().0)].concat()
    }

    fn discard(&self) {
        self.discarded.store(true, Ordering::Release);
    }

    /// By its keys' hashes reversed, then their rows (`hash/cut.rs`).
    fn cuts(&self, probe: &Probe, most: usize) -> Option<Vec<Vec<u8>>> {
        self.cut(probe, most)
    }

    /// Each part a run of its buckets, or of a key's rows (`hash/cut.rs`).
    fn ranges_at(self: Arc<Self>, probe: &Probe, cuts: &[Vec<u8>]) -> Option<Vec<Entries>> {
        self.cut_at(probe, cuts)
    }
}

// Unit tests of equality probes with values of the column's type and not,
// estimates, counted pairs, reopening and freeing (RULES.md R-TEST-1,
// R-TEST-2).
#[cfg(test)]
mod tests;

// Unit tests of the queries a hash index answers none of, by the defaults.
#[cfg(test)]
mod defaults;
