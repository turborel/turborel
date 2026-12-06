//! \[DESIGN\] A row-store table's frozen row groups, which make the column
//! store (RULES.md D31). Rows are written to the table's tree, its delta, as
//! a table of the row store keeps them. Once committed before every
//! snapshot, they are frozen into groups of their columns' values
//! (`engine/columns`), and their entries are taken out of the tree.
//!
//! A row's newest state is its entry in the tree, if it has one; else, if
//! a group holds it, its value there, which every reader sees, as it was
//! committed before each one's snapshot. So a change of a frozen row is
//! made as of any row's, over a version committed before every snapshot
//! holding its frozen value (`frozen_version`); and a frozen row deleted
//! keeps its deletion in the tree, so the group's row is not seen again,
//! until a rewrite of the group drops it.
//!
//! Groups are found through a directory, each group's range of row ids
//! apart from the others'. A reader takes the directory as it is when it
//! begins; the tree's entries of rows frozen are taken out only once no
//! reader holds a directory without their group (`freeze.rs`), so no
//! reader misses a row. Of each group the directory holds in memory only
//! its summary (`group/summary.rs`), so a scan passes over a group no
//! condition may match without its header; a header is read as it is
//! needed, and held while it was read recently (`columns/cache.rs`). The
//! summaries are kept on a chain of pages, the first named by the table's
//! meta page, and read as the table first needs them (`unread.rs`).
//!
//! ```text
//! directory:  groups u32, the high bit set if stamps follow
//!             (`stamped.rs`) | each group's stamp u64, if they do |
//!             each group's summary (`group/header.rs`)
//! ```

mod batches;
mod counts;
pub(super) mod extents;
mod fetched;
mod freeze;
mod held;
mod late;
mod merge;
mod ordered;
mod records;
mod rewrite;
mod sampled;
pub(super) use sampled::Chosen;
mod loaded;
mod shadow_bits;
mod stamped;
mod summarized;
pub(super) mod tallies;
mod unread;

use std::borrow::Cow;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Instant;

pub(super) use batches::{Batched, Vetting};
pub(super) use merge::{Merged, Merging};
pub(super) use ordered::Ordered;
use shadow_bits::ShadowBits;
pub(super) use stamped::Loads;

use super::options::Columns;
use super::sealing::Sealing;
use super::version::Version;
use super::{RowTable, corrupt};
use crate::disk::buffer::{BufferPool, FileId};
use crate::disk::pager::PageId;
use crate::engine::columns::cache::{HeaderCache, Slot};
use crate::engine::columns::conditions::ConditionCache;
use crate::engine::columns::group::{self, Group, Pages, Seal, Summary};
use crate::engine::columns::scan::candidates;
pub(super) use crate::engine::tree::LEAST_LOOKUPS;
use crate::error::Result;
use crate::storage::{Conjunction, Row, RowId};
use crate::sync::{lock_builtin, read};
use crate::txn::Timestamp;

/// \[DESIGN\] The cost of a row of the tree scanned for none of its
/// columns, and the cost more if all are read, so a row of all costs 1
/// (`bench/analytics.rs`).
const ROW: f64 = 0.8;
const ROW_COLUMNS: f64 = 0.2;
/// \[DESIGN\] The share by which a row of the tree scanned costs more if
/// the buffer pool missed its page, read from the system's cache
/// (`bench/kept.rs`, its weights).
pub(super) const ROW_SCAN_MISSED: f64 = 1.1;
/// \[DESIGN\] The cost of a row fetched by id through an index, a row of
/// all columns scanned costing 1 (`bench/kept.rs`, its weights). The three
/// are for its page held by the buffer pool, missed by the pool and read
/// from the system's cache, and read from the disk. The last is the cached
/// cost plus a page read from the disk less one from the cache
/// (`bench/pages.rs`), in rows scanned.
pub(super) const ROW_FETCH_HELD: f64 = 8.6;
pub(super) const ROW_FETCH_CACHED: f64 = 72.0;
pub(super) const ROW_FETCH_DISK: f64 = 5900.0;
/// \[DESIGN\] STORAGE.SYSTEM_CACHE_BYTES by default, the bytes of the
/// data file the system's cache is taken to hold beyond the pool. A
/// machine of the default budget (MEMORY.BUDGET_BYTES, 1 GiB) is taken to
/// leave its cache a few times as much; a file up to this past its pool is
/// priced as it was measured, in the cache.
pub const SYSTEM_CACHE_BYTES: u64 = 4 << 30;
/// \[DESIGN\] Bytes of a row's entry in the tree besides its record, for
/// its key, its version and its slot.
const ENTRY_BYTES: f64 = 32.0;
/// \[DESIGN\] The page content a table's file is priced at if its pool
/// cannot say, which it can for every table's file, a pager's.
const PRICED_PAGE: usize = 4096;
/// \[DESIGN\] (RULES.md D3894) The rows a page is priced as holding before
/// statistics give a row's width, about forty bytes a row on the smallest
/// page. It is a prior, not a size. A table's column types give no width,
/// since characters are kept varying in a record and a declared length is
/// a bound, and it prices a table only until its tree counts
/// `LEAST_LOOKUPS` lookups or its statistics are gathered.
const PRICED_PAGE_ROWS: f64 = 100.0;
/// \[DESIGN\] The cost of a frozen row scanned for none of its columns, a
/// row of the tree's costing 1, and the cost more if all are read
/// (`bench/analytics.rs`).
const FROZEN_ROW: f64 = 0.25;
const FROZEN_COLUMNS: f64 = 0.75;
/// \[DESIGN\] What fetching a frozen row costs, a row of the tree's
/// costing 1. `FROZEN_FETCH` finds its group and place, whatever is read.
/// `FROZEN_FETCH_COLUMN` is added for each column read, each a chunk of
/// its own on a page of its own. The two make the line through one and
/// four columns read by scattered row ids with every header held, against
/// the tree's row (`bench/fetch.rs`, RULES.md D1091, D1097).
const FROZEN_FETCH: f64 = 0.26;
const FROZEN_FETCH_COLUMN: f64 = 0.6;

/// A frozen page's context for its encodings. It is the page's number with
/// the high bit set, so it is apart from the row ids that are the contexts
/// of rows' values.
const FROZEN: u64 = 1 << 63;
/// Bytes of a chain page's link (`columns/group.rs`).
const LINK: usize = 8;

impl Seal for Sealing {
    fn seal(&self, page: u64, content: &[u8]) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity(content.len());
        self.value(page | FROZEN, content, &mut out)?;
        Ok(out)
    }

    fn open<'a>(&self, page: u64, stored: &'a [u8]) -> Result<Cow<'a, [u8]>> {
        self.plain_value(page | FROZEN, stored)
    }
}

/// A group of the directory, held as its summary. Its pages are freed once
/// it is retired and no reader holds it.
pub(super) struct Entry {
    pub(super) summary: Summary,
    /// The rows of its range the tree may have entries for
    /// (`shadow_bits.rs`).
    pub(super) shadow: ShadowBits,
    headers: Arc<HeaderCache>,
    /// Its group's header, while the cache holds it (RULES.md D1090).
    slot: Arc<Slot>,
    pool: Arc<BufferPool>,
    file: FileId,
    /// Of a group written as an extent, its segment, held while the entry
    /// is, and where the extent starts in it (RULES.md D1146).
    extent: Option<(Arc<extents::Segment>, u64)>,
    /// Its pages, once it is retired.
    retired: Mutex<Option<Vec<PageId>>>,
    /// Who made it, if not committed before every snapshot (`stamped.rs`).
    made: AtomicU64,
    /// \[DESIGN\] (RULES.md D3859) Its number among the entries made since
    /// the process began, never given another. The conditions' cache names
    /// its group by it (`columns/conditions.rs`), so a group written again,
    /// a new entry, is never taken for the one it replaced.
    pub(super) generation: u64,
}

/// The number the next entry made is given (`Entry::generation`).
static GENERATIONS: AtomicU64 = AtomicU64::new(1);

impl Drop for Entry {
    fn drop(&mut self) {
        self.headers.forget(self.header_key());
        // An extent's pages are its segment's, given up with it.
        if let Some(pages) = lock_builtin(&self.retired).take().filter(|_| self.extent.is_none()) {
            for page in pages {
                // A page that cannot be freed is left, as a drop cannot fail.
                let _ = self.pool.free(self.file, page);
            }
        }
    }
}

impl Entry {
    /// Where the pool holds its group's header, by its file and first page.
    fn header_key(&self) -> (FileId, PageId) {
        (self.file, PageId(self.base().saturating_add(self.summary.header.0)))
    }

    /// Where its extent starts in its segment, 0 if it is on pages.
    fn base(&self) -> u64 {
        self.extent.as_ref().map_or(0, |(_, base)| *base)
    }

    /// Marks it retired. Its group's `pages` are freed when the last reader
    /// is done.
    fn retire(&self, pages: Vec<PageId>) {
        *lock_builtin(&self.retired) = Some(pages);
    }
}

/// The groups of a table, in row id order.
#[derive(Default)]
pub(super) struct Directory {
    pub(super) groups: Vec<Arc<Entry>>,
    /// Whether a group is not committed before every snapshot, so a reader
    /// takes the groups it sees (`stamped.rs`).
    pending: bool,
    /// The whole directory this one is a part of, held with it.
    _whole: Option<Arc<Directory>>,
}

impl Directory {
    /// The group whose range holds row `id`, if any.
    pub(super) fn holding(&self, id: RowId) -> Option<&Arc<Entry>> {
        let at = self.groups.partition_point(|e| e.summary.last < id);
        self.groups.get(at).filter(|e| e.summary.first <= id)
    }

    /// The last row id of its last group.
    fn last(&self) -> Option<RowId> {
        self.groups.last().map(|e| e.summary.last)
    }

    /// How many rows its groups hold.
    pub(super) fn rows(&self) -> u64 {
        self.groups.iter().map(|e| u64::from(e.summary.rows)).sum()
    }

    /// Another of the same groups, so the readers of this one, the table's
    /// whole directory, are told apart from those that come after
    /// (`freeze.rs`, RULES.md D1140).
    fn again(&self) -> Directory {
        Directory { groups: self.groups.clone(), pending: self.pending, _whole: None }
    }
}

/// The tree's entries of rows frozen, taken out once no reader holds a
/// directory from before their group.
struct Retiring {
    before: std::sync::Weak<Directory>,
    entries: Vec<(RowId, Vec<u8>)>,
}

/// The pages of the values out of line of entries taken out, freed once
/// no reader holds the directory that stood as they were taken out.
struct Freeing {
    after: std::sync::Weak<Directory>,
    pages: Vec<PageId>,
}

/// \[DESIGN\] A table's frozen row groups, and how its rows are frozen.
pub(super) struct Frozen {
    /// How its rows are frozen, if it is the column store's.
    columns: RwLock<Option<Columns>>,
    directory: RwLock<Arc<Directory>>,
    /// The first page of the directory as stored, 0 for none.
    stored: AtomicU64,
    /// The first page of the directory stored and not yet read, 0 once
    /// it is read, and the lock its read is made under (`unread.rs`).
    unread: AtomicU64,
    reading: Mutex<()>,
    /// Held while rows are frozen, one freeze at a time.
    freezing: Mutex<()>,
    retiring: Mutex<Vec<Retiring>>,
    freeing: Mutex<Vec<Freeing>>,
    /// Commit timestamps, each with when it was, so a freeze waits out
    /// COLUMNSTORE.FREEZE_DELAY (`freeze.rs`).
    commits: Mutex<std::collections::VecDeque<(Timestamp, Instant)>>,
    /// When a freeze last found too few rows, and its cutoff, so it is not
    /// tried again before either has moved on (`freeze.rs`, D1460).
    tried: Mutex<Option<(Instant, Timestamp)>>,
    /// The frozen rows given an entry of the tree since groups were last
    /// looked at for a rewrite (`rewrite.rs`).
    shadowed: AtomicU64,
    /// The least row id a freeze under way may freeze, `NOT_FREEZING` if
    /// none is. A deletion of a row from it on is kept (`freeze.rs`).
    freezing_from: AtomicU64,
    /// One past the last row id of its groups, 0 if it has none. A write
    /// of a row from it on marks no group's shadow bits.
    groups_end: AtomicU64,
    /// Whether it has never frozen rows nor held a group, as a table of
    /// the row store has not. Its writes and commits then read this alone,
    /// not the locks of `columns` and `directory`, which every session
    /// writing the table would share. Never set again once clear.
    plain: std::sync::atomic::AtomicBool,
    /// Whether scans trust the shadow bits. They do, but in tests that
    /// read the tree over every group as if every bit were set.
    trust_bits: std::sync::atomic::AtomicBool,
    /// A load whose rows go straight to groups, and the groups recovery
    /// has yet to settle (`stamped.rs`).
    loads: Loads,
    /// The segments its loads write their groups to (`extents.rs`).
    pub(super) extents: Arc<extents::Extents>,
    /// \[EXTENSION\] What its scans and freezes did of its groups (`tallies.rs`).
    pub(super) tallies: Arc<tallies::GroupTallies>,
    /// \[DESIGN\] (RULES.md D3859) Its store's conditions' cache
    /// (`TableFiles::conditions`), none for a table made apart from one.
    pub(super) conditions: Option<Arc<ConditionCache>>,
}

/// What `Frozen::freezing_from` holds while no freeze is under way.
const NOT_FREEZING: u64 = u64::MAX;

impl Frozen {
    /// A table of no groups, freezing as `columns` says, if at all.
    pub(super) fn new(columns: Option<Columns>) -> Frozen {
        Frozen {
            plain: std::sync::atomic::AtomicBool::new(columns.is_none()),
            columns: RwLock::new(columns),
            directory: RwLock::default(),
            stored: AtomicU64::new(0),
            unread: AtomicU64::new(0),
            reading: Mutex::new(()),
            freezing: Mutex::new(()),
            retiring: Mutex::default(),
            freeing: Mutex::default(),
            commits: Mutex::default(),
            tried: Mutex::new(None),
            shadowed: AtomicU64::new(0),
            freezing_from: AtomicU64::new(NOT_FREEZING),
            groups_end: AtomicU64::new(0),
            trust_bits: std::sync::atomic::AtomicBool::new(true),
            loads: Loads::default(),
            extents: Arc::default(),
            tallies: Arc::default(),
            conditions: None,
        }
    }

    /// As it is, its scans keeping what they judged in `conditions`
    /// (RULES.md D3859).
    pub(super) fn cached(self, conditions: &Arc<ConditionCache>) -> Frozen {
        Frozen { conditions: Some(Arc::clone(conditions)), ..self }
    }

    /// Notes a frozen row given an entry of the tree, changed or deleted.
    pub(super) fn shadow(&self) {
        self.shadowed.fetch_add(1, Ordering::AcqRel);
    }

    /// The directory, as it is now, read or not (`unread.rs`).
    fn current(&self) -> Result<Arc<Directory>> {
        Ok(Arc::clone(&*read(&self.directory)?))
    }

    /// The first page of the directory as stored, 0 for none.
    pub(super) fn stored(&self) -> u64 {
        self.stored.load(Ordering::Acquire)
    }

    /// How its rows are frozen, if they are.
    pub(super) fn columns(&self) -> Option<Columns> {
        read(&self.columns).ok().and_then(|c| *c)
    }

    /// Whether it has never frozen rows nor held a group (`plain`).
    pub(super) fn plain(&self) -> bool {
        self.plain.load(Ordering::Acquire)
    }

    /// Notes its groups end before row `end`, 0 for no group.
    pub(super) fn end_groups(&self, end: RowId) {
        if end != 0 {
            self.plain.store(false, Ordering::Release);
        }
        self.groups_end.store(end, Ordering::SeqCst);
    }

    /// How its rows are frozen now.
    pub(super) fn reconfigure(&self, columns: Option<Columns>) {
        if columns.is_some() {
            self.plain.store(false, Ordering::Release);
        }
        if let Ok(mut held) = self.columns.write() {
            *held = columns;
        }
    }
}

impl RowTable {
    /// Where its groups' pages are, sealed as its rows are.
    pub(super) fn group_pages(&self) -> Result<Pages<'_, Sealing>> {
        let capacity = self.pool.capacity(self.file)?.saturating_sub(self.sealing.overhead()).saturating_sub(LINK);
        let columns = self.frozen.columns();
        let (compress, pax, imprints) =
            (columns.is_none_or(|c| c.compress), columns.is_some_and(|c| c.pax), columns.is_some_and(|c| c.imprints));
        Ok(Pages {
            pool: &self.pool,
            file: self.file,
            capacity,
            sealing: &self.sealing,
            compress,
            pax,
            imprints,
            kernels: &*self.kernels,
            base: 0,
            sink: None,
        })
    }

    /// Marks every group retired as the table is dropped, so its pages are
    /// freed when the last reader is done.
    pub(super) fn retire_all(&self) -> Result<()> {
        for entry in &self.groups()?.groups {
            entry.retire(self.group_of(entry, None)?.pages()?);
        }
        Ok(())
    }

    /// Row `id`'s frozen values, if a group holds it now.
    pub(super) fn frozen_row(&self, id: RowId, columns: Option<&[usize]>) -> Result<Option<Row>> {
        self.frozen_in(&*self.groups()?, id, columns)
    }

    /// Whether a group's range holds row `id`, or a freeze under way may
    /// freeze it. If so, a deletion of it is kept.
    pub(super) fn frozen_holds(&self, id: RowId) -> bool {
        id >= self.frozen.freezing_from.load(Ordering::SeqCst) || self.groups().is_ok_and(|d| d.holding(id).is_some())
    }

    /// A version of row `id`, made as its group was (`stamped.rs`), holding
    /// its frozen values, and the pages of its values out of line; none if
    /// no group holds it.
    pub(super) fn frozen_version(&self, id: RowId) -> Result<Option<(Vec<u8>, Vec<PageId>)>> {
        let directory = self.groups()?;
        let Some(maker) = directory.holding(id).map(|e| self.group_maker(e)) else { return Ok(None) };
        let Some(row) = self.frozen_in(&directory, id, None)? else { return Ok(None) };
        let (record, pages) = self.encode(id, &row)?;
        Ok(Some((Version { maker, deleted: false, older: None, record: &record }.encode(), pages)))
    }

    /// The group `summary` sums up, as an entry of the directory, in
    /// `extent`'s segment if given, else on its table's pages.
    fn entry_in(&self, summary: Summary, extent: Option<(Arc<extents::Segment>, u64)>) -> Arc<Entry> {
        Arc::new(Entry {
            shadow: ShadowBits::new(summary.first, summary.last),
            summary,
            headers: Arc::clone(&self.headers),
            slot: Arc::default(),
            pool: Arc::clone(&self.pool),
            file: extent.as_ref().map_or(self.file, |(segment, _)| segment.file),
            extent,
            retired: Mutex::new(None),
            made: AtomicU64::new(0),
            generation: GENERATIONS.fetch_add(1, Ordering::Relaxed),
        })
    }

    /// `group`, just written, as an entry of the directory, its header held.
    fn entry_of(&self, group: Group) -> Result<Arc<Entry>> {
        let header = *group.header.first().ok_or_else(|| corrupt("a group has no header"))?;
        let entry = self.entry_in(Summary::of(&group, header)?, None);
        self.headers.put(entry.header_key(), &entry.slot, &Arc::new(group));
        Ok(entry)
    }

    /// Stores `directory`, and names it in the meta page; frees the one
    /// stored before.
    fn store_directory(&self, directory: &Directory) -> Result<()> {
        self.frozen.extents.name(directory.groups.iter().map(|e| &e.summary));
        let mut bytes = stamped::count_of(directory)?;
        for e in &directory.groups {
            group::put_summary(&mut bytes, &e.summary, self.format.types())?;
        }
        let pages = self.group_pages()?;
        let chain = group::write_chain(&pages, &bytes)?;
        let first = chain.first().map_or(0, |p| p.0);
        let before = self.frozen.stored.swap(first, Ordering::AcqRel);
        self.write_meta()?;
        if before != 0 {
            let (_, old) = group::read_chain(&pages, PageId(before))?;
            pages.free(&old);
        }
        Ok(())
    }

    /// The planner's cost of a scan of `columns` (`TableStorage::scan_cost`).
    /// Each row of the tree costs as `ROW` and `ROW_COLUMNS` say, times one
    /// more `ROW_SCAN_MISSED` of the share of its pages the pool does not
    /// hold (`held_share`). Each frozen row costs as `FROZEN_ROW` and
    /// `FROZEN_COLUMNS` say.
    pub(super) fn frozen_scan_cost(&self, columns: &[usize]) -> f64 {
        let (frozen, all) = self.frozen_share();
        let width = f64::from(u32::try_from(self.format.columns()).unwrap_or(u32::MAX)).max(1.0_f64);
        let read = f64::from(u32::try_from(columns.len()).unwrap_or(u32::MAX)).min(width) / width;
        let missed = 1.0_f64 + ROW_SCAN_MISSED * (1.0_f64 - self.held_share());
        (all - frozen).max(0.0_f64) * (ROW + ROW_COLUMNS * read) * missed + frozen * (FROZEN_ROW + FROZEN_COLUMNS * read)
    }

    /// The share of the table's rows a scan told `conditions` reads
    /// (`TableStorage::scan_share`). It reads every row of the tree, and
    /// the frozen rows of the groups they may match. Of a group whose header
    /// is held, it reads only the chunks they may match (`columns/scan.rs`).
    pub(super) fn frozen_read_share(&self, conditions: &Conjunction) -> f64 {
        let Ok(directory) = self.groups() else { return 1.0_f64 };
        let (frozen, all) = self.frozen_share();
        let read: u64 = directory
            .groups
            .iter()
            .filter(|e| e.summary.may_match(Some(conditions)))
            // Of a header held without a column the conditions read, every
            // row, as of one not held (RULES.md D1173). A slot a panic
            // poisoned is counted so too, since this is an estimate and the
            // read itself reports it.
            .map(|e| match e.slot.peek().ok().flatten().and_then(|group| candidates(&group, Some(conditions)).ok()) {
                Some(runs) => runs.iter().map(|(from, to)| u64::from(to.saturating_sub(*from))).sum(),
                None => u64::from(e.summary.rows),
            })
            .sum();
        let read = crate::storage::cost_of(usize::try_from(read).unwrap_or(usize::MAX));
        if all > 0.0_f64 { ((all - frozen).max(0.0_f64) + read).min(all) / all } else { 1.0_f64 }
    }

    /// The share of its fetches' pages the buffer pool holds. Once its tree
    /// has counted `LEAST_LOOKUPS`, it is as the lookups found them
    /// (`BLinkTree::missed_share`). Before that, it is the pool's bytes over
    /// the table's, sized by its statistics' width, else as if a page held
    /// `PRICED_PAGE_ROWS` rows. A table of no row is held whole.
    pub(super) fn held_share(&self) -> f64 {
        if let Some(missed) = self.tree.missed_share(LEAST_LOOKUPS) {
            return 1.0_f64 - missed;
        }
        let count = |n: usize| f64::from(u32::try_from(n).unwrap_or(u32::MAX));
        let page = count(self.pool.capacity(self.file).unwrap_or(PRICED_PAGE));
        let pool = count(self.pool.frames()) * page;
        let width = self.gathered.get().map_or(page / PRICED_PAGE_ROWS, |s| s.width.max(1.0_f64));
        let table = count(self.counted.live.load(Ordering::Acquire)) * (width + ENTRY_BYTES);
        if table > 0.0_f64 { (pool / table).min(1.0_f64) } else { 1.0_f64 }
    }

    /// The share of the pages the pool misses that the system's cache holds.
    /// Of the file's pages in use past the pool's, it holds as many as
    /// STORAGE.SYSTEM_CACHE_BYTES. It holds all if none are past the pool.
    fn cached_share(&self) -> f64 {
        let pages = |n: u64| crate::stats::parts::count(n);
        let page = self.pool.capacity(self.file).unwrap_or(PRICED_PAGE);
        let page = u64::try_from(page).unwrap_or(u64::MAX).max(1);
        let cache = pages(self.system_cache.load(Ordering::Acquire).checked_div(page).unwrap_or(u64::MAX));
        let frames = pages(u64::try_from(self.pool.frames()).unwrap_or(u64::MAX));
        let past = pages(self.pool.pages_in_use(self.file).unwrap_or(0)) - frames;
        if past > 0.0_f64 { (cache / past).min(1.0_f64) } else { 1.0_f64 }
    }

    /// The planner's cost of a row fetched by id (`TableStorage::fetch_cost`).
    /// The share the pool holds costs `ROW_FETCH_HELD`. The rest costs as
    /// read from the system's cache by the share it holds, else from the
    /// disk. The share of the rows frozen is scaled by `FROZEN_FETCH` and
    /// `FROZEN_FETCH_COLUMN` for each of the `columns` read.
    pub(super) fn frozen_fetch_cost(&self, columns: usize) -> f64 {
        let (frozen, all) = self.frozen_share();
        let share = if all > 0.0_f64 { (frozen / all).min(1.0_f64) } else { 0.0_f64 };
        let fetch = ROW_FETCH_HELD + self.page_missed_cost() * (1.0_f64 - self.held_share());
        let frozen_row = FROZEN_FETCH + FROZEN_FETCH_COLUMN * crate::storage::cost_of(columns);
        fetch * (1.0_f64 - share + frozen_row * share)
    }

    /// The cost more of a fetch whose page the pool missed than of one it
    /// held (`TableStorage::miss_cost`). It is read from the system's cache
    /// by the share the cache holds, else from the disk.
    pub(super) fn page_missed_cost(&self) -> f64 {
        ROW_FETCH_DISK + (ROW_FETCH_CACHED - ROW_FETCH_DISK) * self.cached_share() - ROW_FETCH_HELD
    }

    /// The rows frozen, and all the table's rows, as costs.
    fn frozen_share(&self) -> (f64, f64) {
        let frozen = self.groups().map_or(0, |d| d.rows());
        (
            crate::storage::cost_of(usize::try_from(frozen).unwrap_or(usize::MAX)),
            crate::storage::cost_of(self.counted.live.load(Ordering::Acquire)),
        )
    }

    /// Notes a commit at `at`, for COLUMNSTORE.FREEZE_DELAY.
    pub(super) fn note_commit(&self, at: Timestamp) {
        if self.frozen.plain() {
            return;
        }
        let Some(columns) = read(&self.frozen.columns).ok().and_then(|c| *c) else { return };
        if columns.freeze_delay > 0 {
            freeze::noted(&mut lock_builtin(&self.frozen.commits), at, columns.freeze_delay);
        }
    }
}

// Unit tests. Rows are frozen when due, under readers and as rows are
// deleted. Frozen rows are written, recovered and reopened. Groups are
// dropped, written again, compressed and sorted. Headers are read as they
// are needed (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;

// Unit tests of frozen rows read past the tree's entries shadowing them.
#[cfg(test)]
mod shadowed;
