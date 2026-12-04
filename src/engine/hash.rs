//! \[DESIGN\] A hash table over the buffer pool, by linear hashing (Litwin,
//! "Linear Hashing: A New Tool for File and Table Addressing", VLDB 1980).
//! Keys and values are bytes, and a key may have many values. The table
//! grows and shrinks a bucket at a time as it fills and empties, with no
//! directory to double. Its pages are those of one pager file, read and
//! written through the pool, so a table larger than the pool's frames
//! lives in its file. The hash index method keeps its entries in one, and
//! a statement's operators spill to one (RULES.md D38).
//!
//! * Bucket b is a chain of pages (`hash/bucket.rs`). Its entries are in
//!   the order added, and found in a page by a binary search of their
//!   hashes. With 2^L + s buckets, at level L with split pointer s, a key
//!   whose hash is h is in bucket h mod 2^L. If that is below s, and so
//!   already split, it is in h mod 2^(L+1).
//! * The table grows when an insert overflows its bucket's page and the
//!   entries take more than three quarters of a page a bucket. Bucket s
//!   then splits. Its entries for which h mod 2^(L+1) is s + 2^L move, in
//!   order, to a new bucket of that number. Then s goes on, and goes to 0
//!   at the next level once every bucket of this one has split.
//! * The table shrinks when a remove empties a page and the entries take
//!   less than a quarter of a page a bucket. The last bucket merges back
//!   into the one it split from, its entries after those there, and its
//!   pages are freed.
//! * All a key's entries are in one bucket, in the order added, through
//!   splits and merges. `get` gives them so, and `values` does too, a page
//!   at a time (`hash/values.rs`). In a table of rows, a hash index's, a
//!   key whose entries outgrow a page keeps them in a B-link tree its
//!   bucket names instead, given after the bucket's in the order of their
//!   values (`hash/overflow.rs`, RULES.md D2751).
//! * A search of a key locks nothing. It reads the shape (level and split
//!   pointer, one word) and the bucket's first page (the directory, in
//!   memory). Then it reads the chain a page at a time under the pool's
//!   latch, and checks that the shape's version is as it was. A split or
//!   merge moves entries between pages and frees pages, so it makes the
//!   version odd while it works. A reader that overlapped one reads again.
//!   A scan of every entry reads a bucket at a time, under its stripe's
//!   lock, and the shape does not change while it lives (`hash/scan.rs`).
//! * The writers of a bucket hold its stripe's lock, so writers of
//!   different stripes go on together. An insert appends to its chain's
//!   last page, which the table keeps in memory once found, so a key of
//!   many entries costs no walk of its chain. Only a split or merge, which
//!   rewrites the chains, forgets it. A split or merge holds the locks of
//!   the buckets it changes. One change of shape is made at a time, and
//!   none is waited for. A writer that finds one under way leaves the next
//!   to the writer after it. The entry and byte counts are kept by stripe.
//!
//! The directory maps a bucket number to its first page. It is kept in
//! directory pages that the meta page lists, and in memory, a segment of
//! it read as a bucket of the segment is first used (`hash/heads.rs`). It holds as
//! many buckets as fit in as many directory pages as the meta page can
//! list, rounded up to a whole segment. Past that the table stops
//! splitting, and its chains grow longer instead.

mod bucket;
mod cut;
mod directory;
mod heads;
mod overflow;
mod rewrite;
mod scan;
mod shape;
#[cfg(test)]
mod tests;
mod values;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use bucket::{Entry, fragment};
pub use cut::{Reversed, reversed_of};
use overflow::ROW;
use rewrite::Rewriter;
use shape::Shape;

use crate::disk::buffer::{BufferPool, FileId};
use crate::disk::pager::PageId;
use crate::engine::tree::BLinkTree;
use crate::error::{Code, Result, SqlError};
use crate::hash::xxhash::{Xxh3Map, xxh3_64};
use crate::sync::lock_builtin;

/// The format of the meta page.
const FORMAT: u8 = 1;
/// Where each field of the meta page begins. The fields are the format u8,
/// level u8, split u64, entries u64, bytes u64 and directory pages u32. The
/// directory pages' numbers follow, a u64 each.
const LEVEL_AT: usize = 1;
const SPLIT_AT: usize = 2;
const ENTRIES_AT: usize = 10;
const BYTES_AT: usize = 18;
const LISTED_AT: usize = 26;
/// Bytes of the meta page before its directory pages.
const META_HEADER: usize = 30;
/// Bytes of a page number, and of each count the meta page holds.
const WORD: usize = 8;
/// Stripes of bucket locks and counts.
const STRIPES: u64 = 64;
/// Buckets of a segment of the directory in memory.
const SEGMENT: usize = 1_024;

/// The error for a page that is not one of a hash table's.
#[cold]
#[inline(never)]
fn corrupt(why: &str) -> SqlError {
    SqlError::new(Code::Corrupt, format!("[DESIGN] a hash table is malformed: {why}"))
}

/// The hash of `key`. It is the same on every platform and run, as it
/// places entries in a file.
fn hash(key: &[u8]) -> u64 {
    xxh3_64(key)
}

/// Adds `n` to `counter`, which wraps. One stripe's count may go below
/// zero, and only the sum over the stripes means anything.
fn add(counter: &AtomicU64, n: i64) {
    if n >= 0 {
        counter.fetch_add(n.unsigned_abs(), Ordering::AcqRel);
    } else {
        counter.fetch_sub(n.unsigned_abs(), Ordering::AcqRel);
    }
}

/// A stripe. It holds the lock its buckets' writers hold and the counts it
/// keeps, alone on its cache lines.
#[repr(align(128))]
#[derive(Default)]
struct Stripe {
    lock: Mutex<()>,
    entries: AtomicU64,
    bytes: AtomicU64,
}

/// \[DESIGN\] A linear hash table in pager file `file` of `pool`. It may be
/// shared between threads.
pub struct HashTable {
    pool: Arc<BufferPool>,
    file: FileId,
    meta: PageId,
    /// The bytes a page holds.
    capacity: usize,
    /// The shape, packed (`Shape::packed`).
    shape: AtomicU64,
    /// Odd while a change of shape is made.
    version: AtomicU64,
    /// The first page of each bucket, in segments of `SEGMENT`, each read
    /// from the directory as it is first used (`hash/heads.rs`).
    heads: Box<[OnceLock<Box<[AtomicU64]>>]>,
    /// The directory pages and buckets the table was opened with.
    stored: (Box<[PageId]>, u64),
    /// The directory pages, held while the shape changes.
    directory: Mutex<Vec<PageId>>,
    stripes: Box<[Stripe]>,
    /// Scans of every bucket under way (`hash/scan.rs`). While any is, the
    /// shape does not change.
    scans: AtomicU64,
    /// The last page of each bucket's chain an insert found, 0 if none,
    /// in segments as `heads`. It is set and read under the bucket's
    /// writers' lock, and forgotten by a split or merge of it.
    tails: Box<[OnceLock<Box<[AtomicU64]>>]>,
    /// Whether it is a table of rows, whose keys of many entries keep them
    /// in trees (`hash/overflow.rs`).
    rows: bool,
    /// The trees of keys opened or made, by meta page, each opened as it is
    /// first used, so an open reads none.
    trees: Mutex<Xxh3Map<u64, Arc<BLinkTree>>>,
}

/// Entries, each with its key's hash.
type Hashed = Vec<(u64, Entry)>;

/// What a write of a bucket did. It is the write's result, and the entries
/// and bytes it added, negative if it removed them.
type Written<T> = (T, i64, i64);

impl HashTable {
    /// Creates an empty table in pager file `file` of `pool`. It has a meta
    /// page, a directory page and one empty bucket.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if `file` is not a registered pager file, and the
    /// buffer pool's errors.
    pub fn create(pool: Arc<BufferPool>, file: FileId) -> Result<HashTable> {
        let head = Self::new_page(&pool, file, bucket::empty())?;
        let directory = Self::new_page(&pool, file, head.0.to_le_bytes().to_vec())?;
        let meta = Self::new_page(&pool, file, Vec::new())?;
        let table = HashTable::with(pool, (file, meta), Shape { level: 0, split: 0 }, vec![directory])?;
        table.set_head(0, head)?;
        table.persist()?;
        Ok(table)
    }

    /// Opens the table whose meta page is `meta` in pager file `file`.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if `meta` is not a table's meta page, or it lists more
    /// or fewer directory pages than its buckets take. Otherwise as
    /// `create`. A directory page that holds fewer buckets than it should
    /// is refused as they are first used (`hash/heads.rs`).
    pub fn open(pool: Arc<BufferPool>, file: FileId, meta: PageId) -> Result<HashTable> {
        let page = pool.read(file, meta.0)?.to_vec();
        let u64_at = |at: usize| page.get(at..at.saturating_add(WORD)).and_then(|b| b.try_into().ok()).map(u64::from_le_bytes);
        let (Some(&FORMAT), Some(&level), Some(split), Some(entries), Some(bytes)) =
            (page.first(), page.get(LEVEL_AT), u64_at(SPLIT_AT), u64_at(ENTRIES_AT), u64_at(BYTES_AT))
        else {
            return Err(corrupt(&format!("page {} is not a meta page of this format", meta.0)));
        };
        let listed = page.get(LISTED_AT..META_HEADER).and_then(|b| b.try_into().ok()).map_or(0, u32::from_le_bytes);
        let at = |d: u32| META_HEADER.saturating_add(usize::try_from(d).unwrap_or(usize::MAX).saturating_mul(WORD));
        let directory: Vec<PageId> = (0..listed)
            .map(|d| u64_at(at(d)).map(PageId))
            .collect::<Option<_>>()
            .ok_or_else(|| corrupt("its meta page lists directory pages it has not"))?;
        let shape = Shape { level, split };
        let per_page = pool.capacity(file)?.checked_div(WORD).unwrap_or(0).max(1);
        if !usize::try_from(shape.buckets()).is_ok_and(|b| b.div_ceil(per_page) == directory.len()) {
            return Err(corrupt(&format!("its {} directory pages do not hold {} buckets", directory.len(), shape.buckets())));
        }
        let mut table = HashTable::with(pool, (file, meta), shape, directory.clone())?;
        table.stored = (directory.into_boxed_slice(), shape.buckets());
        if let Some(first) = table.stripes.first() {
            first.entries.store(entries, Ordering::Release);
            first.bytes.store(bytes, Ordering::Release);
        }
        Ok(table)
    }

    /// It, counting `entries` entries taking `bytes` bytes. Those are the
    /// counts recorded with its pages at a checkpoint (`counts`). Its meta
    /// page is written only as it grows or shrinks and when persisted, so it
    /// may hold older ones.
    #[must_use]
    pub fn counted(self, (entries, bytes): (u64, u64)) -> HashTable {
        for s in &self.stripes {
            s.entries.store(0, Ordering::Release);
            s.bytes.store(0, Ordering::Release);
        }
        if let Some(first) = self.stripes.first() {
            first.entries.store(entries, Ordering::Release);
            first.bytes.store(bytes, Ordering::Release);
        }
        self
    }

    /// Its entries and the bytes they take, for `counted`.
    pub fn counts(&self) -> (u64, u64) {
        (self.len(), self.bytes())
    }

    fn with(pool: Arc<BufferPool>, (file, meta): (FileId, PageId), shape: Shape, directory: Vec<PageId>) -> Result<HashTable> {
        let capacity = pool.capacity(file)?;
        let per_page = capacity.checked_div(WORD).unwrap_or(0);
        let max_buckets = capacity.saturating_sub(META_HEADER).checked_div(WORD).unwrap_or(0).saturating_mul(per_page);
        let heads: Box<[OnceLock<Box<[AtomicU64]>>]> = (0..max_buckets.div_ceil(SEGMENT).max(1)).map(|_| OnceLock::new()).collect();
        let stripes = (0..STRIPES).map(|_| Stripe::default()).collect();
        let (shape, version, directory) = (AtomicU64::new(shape.packed()), AtomicU64::new(0), Mutex::new(directory));
        let tails = (0..heads.len()).map(|_| OnceLock::new()).collect();
        let (stored, scans, trees) = ((Box::default(), 0), AtomicU64::new(0), Mutex::default());
        Ok(HashTable { pool, file, meta, capacity, shape, version, heads, stored, directory, stripes, scans, tails, rows: false, trees })
    }

    fn new_page(pool: &BufferPool, file: FileId, content: Vec<u8>) -> Result<PageId> {
        let (id, mut page) = pool.new_page(file)?;
        *page = content;
        Ok(id)
    }

    /// Its meta page, by which `open` finds it.
    pub fn meta(&self) -> PageId {
        self.meta
    }

    /// The most bytes a key and its value may take together, so that an
    /// entry fits a page.
    pub fn max_entry(&self) -> usize {
        self.capacity.saturating_sub(bucket::HEADER).saturating_sub(bucket::ENTRY_OVERHEAD).min(usize::from(u16::MAX))
    }

    /// Its entries.
    pub fn len(&self) -> u64 {
        self.stripes.iter().fold(0_u64, |n, s| n.wrapping_add(s.entries.load(Ordering::Acquire)))
    }

    /// Whether it has none.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The bytes its entries take.
    fn bytes(&self) -> u64 {
        self.stripes.iter().fold(0_u64, |n, s| n.wrapping_add(s.bytes.load(Ordering::Acquire)))
    }

    /// Its buckets.
    pub fn buckets(&self) -> u64 {
        self.current().buckets()
    }

    fn current(&self) -> Shape {
        Shape::unpacked(self.shape.load(Ordering::Acquire))
    }

    /// The most buckets its directory holds.
    fn max_buckets(&self) -> u64 {
        u64::try_from(self.heads.len().saturating_mul(SEGMENT)).unwrap_or(u64::MAX)
    }

    /// The slot of bucket `b`'s last page kept (`tails`).
    fn tail_slot(&self, b: u64) -> Option<&AtomicU64> {
        let at = usize::try_from(b).ok()?;
        let segment = self.tails.get(at.checked_div(SEGMENT)?)?;
        segment.get_or_init(|| (0..SEGMENT).map(|_| AtomicU64::new(0)).collect()).get(at.checked_rem(SEGMENT)?)
    }

    /// The last page of bucket `b`'s chain, if kept.
    fn tail(&self, b: u64) -> Option<PageId> {
        self.tail_slot(b).map(|slot| slot.load(Ordering::Acquire)).filter(|&p| p != 0).map(PageId)
    }

    /// Keeps `page` as the last of bucket `b`'s chain; 0 forgets it.
    fn set_tail(&self, b: u64, page: u64) {
        if let Some(slot) = self.tail_slot(b) {
            slot.store(page, Ordering::Release);
        }
    }

    fn stripe(&self, b: u64) -> Option<&Stripe> {
        self.stripes.get(usize::try_from(b.checked_rem(STRIPES)?).ok()?)
    }

    /// The locks of the stripes of `buckets`, each once, in order.
    fn lock(&self, buckets: &[u64]) -> Vec<MutexGuard<'_, ()>> {
        let mut stripes: Vec<u64> = buckets.iter().filter_map(|b| b.checked_rem(STRIPES)).collect();
        stripes.sort_unstable();
        stripes.dedup();
        stripes.into_iter().filter_map(|s| self.stripe(s)).map(|s| lock_builtin(&s.lock)).collect()
    }

    /// Runs `write` on the first page of the bucket of a key whose hash is
    /// `h`, under its stripe's lock. The bucket is found again if a split
    /// moved the key while it waited. Then it adds to its stripe's counts
    /// what `write` says.
    fn in_bucket<T>(&self, h: u64, write: impl Fn(u64, PageId) -> Result<Written<T>>) -> Result<T> {
        loop {
            let b = self.current().bucket(h);
            let _locked = self.lock(&[b]);
            if self.current().bucket(h) != b {
                continue;
            }
            let (done, entries, bytes) = write(b, self.head(b)?)?;
            if let Some(s) = self.stripe(b) {
                add(&s.entries, entries);
                add(&s.bytes, bytes);
            }
            return Ok(done);
        }
    }

    /// Adds the entry of `key` and `value`, after any of `key` there.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if it takes more than `max_entry` bytes, or the table is
    /// one of rows and the value is not a row's, and the buffer pool's
    /// errors.
    pub fn insert(&self, key: &[u8], value: &[u8]) -> Result<()> {
        let n = key.len().saturating_add(value.len());
        if n > self.max_entry() {
            return Err(SqlError::new(Code::Api, format!("[DESIGN] a hash table entry of {n} bytes is larger than a page holds")));
        }
        if self.rows && value.len() != ROW {
            return Err(SqlError::new(
                Code::Api,
                format!("[DESIGN] a value of {} bytes is not a row of a hash table of rows", value.len()),
            ));
        }
        let (h, size) = (hash(key), i64::try_from(bucket::size(key, value)).unwrap_or(i64::MAX));
        let grew = self.in_bucket(h, |b, head| {
            let grew = self.append((b, head), (key, value), fragment(h))?;
            // A page added is when a key may have outgrown a page.
            let gained = if grew && self.rows { self.spill(b, head)? } else { 0 };
            Ok((grew, 1, size.saturating_add(gained)))
        })?;
        if grew { self.grow() } else { Ok(()) }
    }

    /// Appends the entry to the chain of bucket `b`, which begins at
    /// `head`. It goes to the last page, or to a new page after it. Returns
    /// whether a page was added. The writers' lock is held, so the last page
    /// found is kept.
    fn append(&self, (b, head): (u64, PageId), entry: (&[u8], &[u8]), f: u32) -> Result<bool> {
        let mut at = self.tail(b).unwrap_or(head);
        while let Some(n) = bucket::next(&self.pool.read(self.file, at.0)?)? {
            at = n;
        }
        let mut page = self.pool.write(self.file, at)?;
        if bucket::append(&mut page, entry, (f, self.capacity))? {
            self.set_tail(b, at.0);
            return Ok(false);
        }
        let mut fresh = bucket::empty();
        bucket::append(&mut fresh, entry, (f, self.capacity))?;
        let added = Self::new_page(&self.pool, self.file, fresh)?;
        bucket::set_next(&mut page, Some(added))?;
        self.set_tail(b, added.0);
        Ok(true)
    }

    /// Removes the first entry of `key` and `value`, and returns whether
    /// there was one.
    ///
    /// # Errors
    ///
    /// As `get`.
    pub fn remove(&self, key: &[u8], value: &[u8]) -> Result<bool> {
        Ok(self.remove_counted(key, value)?.0)
    }

    /// `remove`, and the entries of the key it compared with the one asked
    /// of. A key's tree is looked in after its chain, and the tree's entries
    /// go back to the chain once few (`hash/overflow.rs`).
    pub(super) fn remove_counted(&self, key: &[u8], value: &[u8]) -> Result<(bool, usize)> {
        if self.rows && value.len() != ROW {
            return Ok((false, 0));
        }
        let (h, size) = (hash(key), i64::try_from(bucket::size(key, value)).unwrap_or(i64::MAX));
        let (removed, emptied, compared) = self.in_bucket(h, |b, head| {
            let mut taken = self.take_out((key, value), h, head)?;
            let from_tree = match taken.tree.filter(|_| !taken.chain) {
                Some(meta) => {
                    taken.compared = taken.compared.saturating_add(1);
                    self.take_from_tree(meta, value)?
                }
                None => false,
            };
            let removed = taken.chain || from_tree;
            let mut bytes = if taken.chain { size.saturating_neg() } else { 0 };
            if let Some(meta) = taken.tree.filter(|_| removed) {
                bytes = bytes.saturating_add(self.collapse((b, head), key, (meta, taken.kept))?);
            }
            Ok(((removed, taken.emptied, taken.compared), i64::from(removed).saturating_neg(), bytes))
        })?;
        if emptied {
            self.shrink()?;
        }
        Ok((removed, compared))
    }

    /// The pages of the chain that begins at `head`, and its entries, each
    /// with its key's hash.
    fn chain(&self, head: PageId) -> Result<(Vec<PageId>, Hashed)> {
        let (pages, entries) = self.read_chain(head, usize::MAX)?;
        Ok((pages, entries.unwrap_or_default()))
    }

    /// Whether the entries take more than three quarters of a page a
    /// bucket, or less than a quarter.
    fn fill(&self, buckets: u64) -> (bool, bool) {
        let bytes = u128::from(self.bytes()).saturating_mul(4);
        let room = u128::from(buckets).saturating_mul(u128::try_from(self.capacity).unwrap_or(u128::MAX));
        (bytes > room.saturating_mul(3), bytes < room)
    }

    /// Makes `change` with the version odd, so readers that overlap it
    /// read again.
    fn changing<T>(&self, change: impl FnOnce() -> Result<T>) -> Result<T> {
        self.version.fetch_add(1, Ordering::AcqRel);
        let done = change();
        self.version.fetch_add(1, Ordering::AcqRel);
        done
    }

    /// Splits buckets while the entries fill too many pages, unless another
    /// change of shape, or a scan, is under way.
    fn grow(&self) -> Result<()> {
        let Ok(mut directory) = self.directory.try_lock() else { return Ok(()) };
        while !self.scanned() && self.fill(self.buckets()).0 && self.buckets() < self.max_buckets() {
            self.split(&mut directory)?;
        }
        Ok(())
    }

    /// Splits bucket s. Its entries for the new bucket are written to a
    /// chain of their own. Then the shape is changed, and those that stay
    /// are written over its chain, a page at a time (`hash/rewrite.rs`).
    fn split(&self, directory: &mut Vec<PageId>) -> Result<()> {
        let shape = self.current();
        let (from, image, grown) = (shape.split, shape.buckets(), shape.grown());
        let _locked = self.lock(&[from, image]);
        self.forget_tails(&[from, image]);
        let (pages, entries_read) = self.held_chain(self.head(from)?)?;
        let wide = shape.round().saturating_mul(2).saturating_sub(1);
        let (moving, staying): (Option<Hashed>, Option<Hashed>) =
            entries_read.map(|e| e.into_iter().partition(|(h, _)| h & wide == image)).unzip();
        let head = Self::new_page(&self.pool, self.file, bucket::empty())?;
        let mut moved = Rewriter::over(self, vec![head]);
        self.each_entry((&pages, moving), &mut |h, e| if h & wide == image { moved.push(h, e) } else { Ok(()) })?;
        moved.finish()?;
        self.set_head(image, head)?;
        self.changing(|| {
            self.shape.store(grown.packed(), Ordering::Release);
            let mut stay = Rewriter::over(self, pages.clone());
            self.each_entry((&pages, staying), &mut |h, e| if h & wide == image { Ok(()) } else { stay.push(h, e) })?;
            stay.finish()?.iter().try_for_each(|p| self.pool.free_when_released(self.file, *p))
        })?;
        self.write_directory(directory, grown)?;
        self.write_meta(directory, grown)
    }

    /// Forgets the last pages kept of `buckets`, whose chains a split or
    /// merge rewrites, their locks held.
    fn forget_tails(&self, buckets: &[u64]) {
        for &b in buckets {
            self.set_tail(b, 0);
        }
    }

    /// Merges buckets back while the entries fill too few pages, unless
    /// another change of shape, or a scan, is under way.
    fn shrink(&self) -> Result<()> {
        let Ok(mut directory) = self.directory.try_lock() else { return Ok(()) };
        while !self.scanned() && self.fill(self.buckets()).1 && self.buckets() > 1 {
            self.merge(&mut directory)?;
        }
        Ok(())
    }

    /// Merges the last bucket into the one it split from. Its entries, then
    /// the last's, are written over its chain, a page at a time
    /// (`hash/rewrite.rs`).
    fn merge(&self, directory: &mut Vec<PageId>) -> Result<()> {
        let shape = self.current();
        let after = shape.shrunk();
        let (into, last) = (after.split, shape.buckets().saturating_sub(1));
        let _locked = self.lock(&[into, last]);
        self.forget_tails(&[into, last]);
        let (gone, gone_held) = self.held_chain(self.head(last)?)?;
        let (pages, entries_read) = self.held_chain(self.head(into)?)?;
        self.changing(|| {
            let mut merged = Rewriter::over(self, pages.clone());
            self.each_entry((&pages, entries_read), &mut |h, e| merged.push(h, e))?;
            self.each_entry((&gone, gone_held), &mut |h, e| merged.push(h, e))?;
            let freed = merged.finish()?;
            self.shape.store(after.packed(), Ordering::Release);
            freed.iter().chain(&gone).try_for_each(|p| self.pool.free_when_released(self.file, *p))
        })?;
        self.write_directory(directory, after)?;
        self.write_meta(directory, after)
    }

    /// Frees every page of the table, its keys' trees and its meta page too.
    /// It is for a table no one reads or writes again.
    ///
    /// # Errors
    ///
    /// The buffer pool's errors, and SQLCODE -916 if a chain is malformed.
    pub fn free(&self) -> Result<()> {
        let directory = lock_builtin(&self.directory);
        for b in 0..self.current().buckets() {
            let (pages, entries) = self.chain(self.head(b)?)?;
            for meta in entries.iter().filter_map(|(_, (_, value))| self.marked(value)) {
                self.tree(meta)?.free()?;
            }
            pages.iter().try_for_each(|p| self.pool.free(self.file, *p))?;
        }
        lock_builtin(&self.trees).clear();
        directory.iter().chain(std::iter::once(&self.meta)).try_for_each(|p| self.pool.free(self.file, *p))
    }
}
