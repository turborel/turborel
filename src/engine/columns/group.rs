//! \[DESIGN\] A frozen row group of the column layout (RULES.md D31). It
//! holds rows committed before every snapshot, in row id order or sorted
//! by columns (COLUMNSTORE.ORDER). Each column's values are in chunks
//! (`columns.rs`) on pages of their own. In the hybrid layout
//! (COLUMNSTORE.LAYOUT = 'PAX') each page holds a chunk of each column for
//! a range of rows (`group/pax.rs`).
//!
//! For each chunk the group keeps the rows it holds, its least and
//! greatest values and its nulls, so a scan reads only the chunks a
//! condition may match (zone maps). It also keeps, on pages of their own,
//! a Bloom filter of each part of the columns COLUMNSTORE.BLOOM names
//! (`bloom.rs`), the imprints of each part of each column of exact
//! numbers, datetimes or character strings unless COLUMNSTORE.IMPRINTS is
//! OFF (`imprints.rs`), and the codes of the sketch of the columns
//! COLUMNSTORE.SKETCH names (`sketch.rs`). A group is written once and
//! never changed. A change of one of its rows is the delta's.
//!
//! Its row ids are its least and greatest if every id between is its, in
//! order. If not, they are chunks of their own, each id 8 bytes, in its
//! rows' order. If they are not in increasing order, its rows' positions
//! by id are kept too, each an id and its position in 12 bytes, so a row
//! is found by its id. What describes the group, its header, is kept on a
//! chain of pages.
//!
//! ```text
//! page:    next page u64 (0 for none) | the header's bytes
//! header:  GROUP_FORMAT u8 | first id u64 | last id u64 | rows u32 |
//!          order u32 | each: column u32 | layout u8 (bit 1 of the
//!          hybrid, bit 2 if lengths lanes follow the sketches, bit 4 if
//!          tables of symbols end the header) |
//!          id runs u32 | each: run | by id runs u32 | each: run |
//!          columns u32 | each: runs u32 | each:
//!          run | nulls u32 | bounds u8 (1 if any) | least | greatest |
//!          parts u32 | each, of PART_ROWS rows: nulls u32 | bounds u8 |
//!          least | greatest | filter u8 (1 if any) | page u64 | at u32 |
//!          bytes u32 | imprints u8 (1 if any) | page u64 | at u32 |
//!          bytes u32 | sketch u8 (1 if any) | page u64 | at u32 |
//!          bytes u32;
//!          then of each column: edges u32 | each: bound;
//!          then sketched u32 | each: column u32;
//!          then of each column: sketch edges u32 | each: point u8 | bound;
//!          then, if its layout says so, lanes u32 | each: column u32 |
//!          the lane's chunks as a column's (`lanes.rs`);
//!          then, if its layout says so, tables u32 | each: column u32 |
//!          bytes u32 | the column's table of symbols (`fsst.rs`)
//! run:     first row u32 | rows u32 | page u64 | at u32 | len u32 (0
//!          for the whole page)
//! bound:   length u32 | the value as its type writes it in a record
//! ```
//!
//! Integers are little-endian. Every page passes through the table's
//! encodings, its page number their context.

#[cfg(test)]
mod before;
mod column;
mod header;
mod ids;
mod lanes;
mod pax;
pub mod sink;
mod summary;
mod wanted;
mod written;
mod zones;

use std::borrow::Cow;
use std::sync::Arc;

pub use column::{Column, Decoded, Ordinal, Rowed};
pub use header::{put_summary, read, read_summaries};
pub use lanes::LENGTH;
pub use summary::{Overall, Placed, Summary};
use zones::{bounds_of, put_filters, zone_of};

use super::fsst::Symbols;
use super::{Chunk, sketch};
use crate::disk::buffer::{BufferPool, FileId, FrameNote};
use crate::disk::pager::PageId;
use crate::error::{Code, Result, SqlError};
use crate::storage::RowId;
use crate::value::{DataType, Value};

/// The format of a group's header.
const GROUP_FORMAT: u8 = 1;
/// Bytes of a row id.
const ID: usize = 8;
/// Bytes of a row id and its position.
const BY_ID: usize = 12;
/// Bytes of a chain page's link.
const LINK: usize = 8;

fn corrupt(why: &str) -> SqlError {
    SqlError::new(Code::Corrupt, format!("[DESIGN] a frozen row group is malformed: {why}"))
}

fn too_large() -> SqlError {
    SqlError::new(Code::Unsupported, "[DESIGN] a frozen row group would be too large")
}

/// How a group's pages are sealed as they are stored, and opened as they
/// are read, by the table's encodings with the page's number as context.
pub trait Seal {
    /// `content`, as page `page` stores it.
    ///
    /// # Errors
    ///
    /// An encoding's.
    fn seal(&self, page: u64, content: &[u8]) -> Result<Vec<u8>>;

    /// The content page `page` stores as `stored`. It is `stored` itself if
    /// it passed through no encoding.
    ///
    /// # Errors
    ///
    /// An encoding's, and SQLCODE -916 if `stored` is not what it sealed.
    fn open<'a>(&self, page: u64, stored: &'a [u8]) -> Result<Cow<'a, [u8]>>;
}

/// Where a group's pages are, and how each is sealed.
pub struct Pages<'a, S> {
    /// The pool the pages are read and written through.
    pub pool: &'a BufferPool,
    /// The pager file they are in.
    pub file: FileId,
    /// The content a page holds, less what sealing adds.
    pub capacity: usize,
    /// How its pages are sealed.
    pub sealing: &'a S,
    /// Whether chunks written are compressed (`columns/encoded.rs`).
    pub compress: bool,
    /// Whether groups are written in the hybrid layout (`Group::pax`).
    pub pax: bool,
    /// The kernels its chunks are decoded and judged on (RULES.md D570).
    pub kernels: &'a dyn crate::kernels::Kernels,
    /// Whether groups are written with imprints of the columns that take
    /// them (`columns/imprints.rs`).
    pub imprints: bool,
    /// Where its group's extent starts in its segment, the file, whose
    /// pages are numbered from there. It is 0 for pages of a pager file
    /// (RULES.md D1146).
    pub base: u64,
    /// The extent a group is written to, rather than new pages of the
    /// pool, if it is a load's (`group/sink.rs`).
    pub sink: Option<&'a sink::Sink>,
}

impl<S: Seal> Pages<'_, S> {
    /// A new page holding `content`, sealed.
    pub(super) fn put(&self, content: &[u8], written: &mut Vec<PageId>) -> Result<PageId> {
        if let Some(sink) = self.sink {
            // [DESIGN] RULES.md D1146. It is sealed by its number within the extent.
            let at = sink.put(&self.sealing.seal(sink.next()?, content)?)?;
            written.push(at);
            return Ok(at);
        }
        let (page, mut held) = self.pool.new_page(self.file)?;
        written.push(page);
        *held = self.sealing.seal(page.0, content)?;
        Ok(page)
    }

    /// The content of page `page`, opened.
    ///
    /// # Errors
    ///
    /// The pool's, or the encodings'.
    pub fn get(&self, page: PageId) -> Result<Vec<u8>> {
        self.with(page, |content| Ok(content.to_vec()))
    }

    /// What `read` makes of the content of page `page`, opened, read in
    /// the pool where it passed through no encoding.
    ///
    /// # Errors
    ///
    /// The pool's, the encodings', or `read`'s.
    pub fn with<T>(&self, page: PageId, read: impl FnOnce(&[u8]) -> Result<T>) -> Result<T> {
        self.with_told(page, |content, _| read(content))
    }

    /// As `with`, with `read` told whether the content is read in the pool
    /// because the page passed through no encoding. Such content is read
    /// again as cheaply, so no copy need be kept.
    fn with_told<T>(&self, page: PageId, read: impl FnOnce(&[u8], bool) -> Result<T>) -> Result<T> {
        self.with_found(page, None, read)
    }

    /// As `with_told`, with the page looked for first in the frame `found`
    /// names, if one is given (`BufferPool::read_noted`).
    fn with_found<T>(&self, page: PageId, found: Option<&FrameNote>, read: impl FnOnce(&[u8], bool) -> Result<T>) -> Result<T> {
        let id = self.base.saturating_add(page.0);
        let stored = match found {
            Some(note) => self.pool.read_noted(self.file, id, note)?,
            None => self.pool.read(self.file, id)?,
        };
        let opened = self.sealing.open(page.0, &stored)?;
        let in_place = matches!(opened, Cow::Borrowed(_));
        read(&opened, in_place)
    }

    /// What `read` makes of the bytes of `run` (`Run::at`), as `with`.
    ///
    /// # Errors
    ///
    /// As `with`, and SQLCODE -916 if the run is past its page's end.
    pub fn with_run<T>(&self, run: &Run, read: impl FnOnce(&[u8]) -> Result<T>) -> Result<T> {
        self.with_run_told(run, |bytes, _| read(bytes))
    }

    /// As `with_run`, with `read` told whether the bytes are read in the
    /// pool (`with_told`).
    ///
    /// # Errors
    ///
    /// As `with_run`.
    pub fn with_run_told<T>(&self, run: &Run, read: impl FnOnce(&[u8], bool) -> Result<T>) -> Result<T> {
        self.with_run_found(run, None, read)
    }

    /// What `read` makes of the bytes of `zone`'s run, as `with_run`, with
    /// its page looked for first in the frame the zone notes (RULES.md
    /// D1434).
    pub(super) fn with_zone<T>(&self, zone: &Zone, read: impl FnOnce(&[u8]) -> Result<T>) -> Result<T> {
        self.with_run_found(&zone.run, Some(&zone.found), |bytes, _| read(bytes))
    }

    /// As `with_zone`, with `read` told whether the bytes are read in the
    /// pool (`with_told`).
    pub(super) fn with_zone_told<T>(&self, zone: &Zone, read: impl FnOnce(&[u8], bool) -> Result<T>) -> Result<T> {
        self.with_run_found(&zone.run, Some(&zone.found), read)
    }

    /// As `with_run_told`, with its page looked for first in the frame
    /// `found` names, if one is given.
    fn with_run_found<T>(&self, run: &Run, found: Option<&FrameNote>, read: impl FnOnce(&[u8], bool) -> Result<T>) -> Result<T> {
        if run.len == 0 {
            return self.with_found(run.page, found, read);
        }
        let (at, len) = (usize::try_from(run.at).unwrap_or(usize::MAX), usize::try_from(run.len).unwrap_or(usize::MAX));
        self.with_found(run.page, found, |bytes, in_place| {
            read(bytes.get(at..at.saturating_add(len)).ok_or_else(|| corrupt("a chunk is past its page's end"))?, in_place)
        })
    }

    /// Frees `pages`. A page that cannot be freed is left.
    pub fn free(&self, pages: &[PageId]) {
        // An extent's pages are its segment's, given up with it.
        if self.sink.is_some() || self.base != 0 {
            return;
        }
        for &page in pages {
            let _ = self.pool.free(self.file, page);
        }
    }
}

/// A run of a group's rows, on one page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Run {
    /// The first row's position in the group.
    pub first: u32,
    /// How many rows.
    pub rows: u32,
    /// The page they are on.
    pub page: PageId,
    /// Where on the page they begin. A chunk of a column on a page of its
    /// own takes the whole page, and `at` and `len` are 0. In the hybrid
    /// layout a page holds a chunk of each column (`pax.rs`).
    pub at: u32,
    /// Their bytes from `at`, or 0 for the whole page.
    pub len: u32,
}

impl Run {
    /// A run on page `page` whole.
    pub(super) fn whole(first: u32, rows: u32, page: PageId) -> Run {
        Run { first, rows, page, at: 0, len: 0 }
    }
}

/// A chunk of a column, and what a scan may skip it by.
#[derive(Debug, Clone)]
pub struct Zone {
    /// The rows it holds, and its page.
    pub run: Run,
    /// How many of its values are null.
    pub nulls: u32,
    /// Its least and greatest values that are not null, if any.
    pub bounds: Option<(Value, Value)>,
    /// What a scan may skip each `PART_ROWS` of its rows by, in order, the
    /// last part fewer. A chunk compressed holds many more rows than a scan
    /// should skip at once.
    pub parts: Vec<Part>,
    /// \[DESIGN\] (RULES.md D1342) The table of symbols its group holds of
    /// its column, shared by the column's chunks. The texts of a chunk
    /// coded by it are read by it (`fsst.rs`). None of a column whose group
    /// holds none.
    pub(in crate::engine::columns) table: Option<Arc<Symbols>>,
    /// \[DESIGN\] (RULES.md D1434) The frame of the pool its page was last
    /// found in, read with the zone as the page is (`Pages::with_zone`).
    pub(in crate::engine::columns) found: FrameNote,
}

/// \[DESIGN\] The rows of a chunk a scan skips at once at most. 1024 is
/// the rows of a zone of the row store's (`rows/zones.rs`).
pub const PART_ROWS: u32 = 1024;

/// Of `PART_ROWS` rows of a chunk, what a scan may skip them by.
#[derive(Debug, Clone)]
pub struct Part {
    /// How many of their values are null.
    pub nulls: u32,
    /// Their least and greatest values that are not null, if any.
    pub bounds: Option<(Value, Value)>,
    /// Where their Bloom filter is, if their column has them.
    pub filter: Option<Filter>,
    /// Where their imprints are, if their column has them
    /// (`columns/imprints.rs`).
    pub imprint: Option<Filter>,
    /// Where the codes of their sketch are, if their column has one
    /// (`columns/sketch.rs`).
    pub sketch: Option<Filter>,
}

/// Where a part's Bloom filter, imprints or sketch codes are, `len` bytes
/// from `at` of page `page`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Filter {
    /// The page.
    pub page: PageId,
    /// Where on it the filter begins.
    pub at: u32,
    /// Its bytes.
    pub len: u32,
}

/// \[DESIGN\] A frozen row group, its row ids and its columns' chunks.
#[derive(Debug, Clone)]
pub struct Group {
    /// Its least row id.
    pub first: RowId,
    /// Its greatest row id.
    pub last: RowId,
    /// How many rows it holds.
    pub rows: u32,
    /// The chunks of its row ids, in its rows' order. None if they are
    /// every id from first to last, in order.
    pub ids: Vec<Run>,
    /// The chunks of its rows' positions by id, if its ids are not in
    /// increasing order. None if they are.
    pub by_id: Vec<Run>,
    /// Each column's chunks, in order, of those its header was read for
    /// (RULES.md D1173, `wanted.rs`). None of a column passed over.
    pub columns: Vec<Option<Vec<Zone>>>,
    /// The places of the columns its rows are sorted by, ascending, as
    /// COLUMNSTORE.ORDER said as it was written. None if it is in row id
    /// order.
    pub order: Vec<usize>,
    /// Whether it was written in the hybrid layout, as COLUMNSTORE.LAYOUT
    /// said as it was written. Each page then holds a range of its rows,
    /// a chunk of each column (`pax.rs`).
    pub pax: bool,
    /// Of each column, the edges of its imprints' bins, none if it has no
    /// imprints (`columns/imprints.rs`).
    pub edges: Vec<Vec<Value>>,
    /// The places of the columns COLUMNSTORE.SKETCH named as it was
    /// written, in order.
    pub sketched: Vec<usize>,
    /// Of each column, the edges of its sketch, none if it has none
    /// (`columns/sketch.rs`).
    pub sketches: Vec<sketch::Edges>,
    /// Of each column, the chunks of its lengths lane, each row's octet
    /// length (`lanes.rs`, RULES.md D1319). None of a column that has no
    /// lane, or whose chunks its header was read without.
    pub lanes: Vec<Option<Vec<Zone>>>,
    /// The pages of its header.
    pub header: Vec<PageId>,
    /// Where its pages are read. That is the file, and the place its page
    /// numbers count from in an extent of a segment (RULES.md D1146).
    pub place: (FileId, u64),
}

fn count32(n: usize) -> Result<u32> {
    u32::try_from(n).map_err(|_| too_large())
}

impl Group {
    /// Whether it has imprints of any column (`imprints.rs`).
    pub fn imprinted(&self) -> bool {
        self.edges.iter().any(|e| !e.is_empty())
    }

    /// Every page it is on, each once, because chunks of the hybrid layout
    /// and filters share pages.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if its header was read without a column's chunks.
    pub fn pages(&self) -> Result<Vec<PageId>> {
        let chunks = self.every_zone()?.map(|z| z.run.page);
        let ids = self.ids.iter().chain(&self.by_id).map(|r| r.page);
        let parts = self.every_zone()?.flat_map(|z| &z.parts);
        let filters = parts.flat_map(|p| p.filter.into_iter().chain(p.imprint).chain(p.sketch)).map(|f| f.page);
        let mut all: Vec<PageId> = ids.chain(chunks).chain(filters).chain(self.header.iter().copied()).collect();
        all.sort_unstable_by_key(|p| p.0);
        all.dedup();
        Ok(all)
    }

    /// The places of the columns it has Bloom filters of, in order.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if its header was read without a column's chunks.
    pub fn blooms(&self) -> Result<Vec<usize>> {
        let filtered = |zones: &[Zone]| zones.iter().flat_map(|z| &z.parts).any(|p| p.filter.is_some());
        let mut out = Vec::new();
        for c in 0..self.columns.len() {
            if self.zones(c)?.is_some_and(filtered) {
                out.push(c);
            }
        }
        Ok(out)
    }

    /// Its row ids, in its rows' order.
    ///
    /// # Errors
    ///
    /// As `Pages::get`, and SQLCODE -916 if a page of them is malformed.
    pub fn row_ids<S: Seal>(&self, pages: &Pages<'_, S>) -> Result<Vec<RowId>> {
        if self.ids.is_empty() {
            return Ok((self.first..=self.last).collect());
        }
        let mut out = Vec::with_capacity(usize::try_from(self.rows).unwrap_or(0));
        for run in &self.ids {
            out.extend(pages.with(run.page, ids_of)?);
        }
        Ok(out)
    }

    /// The position of row `id` in the group, if it is there.
    ///
    /// # Errors
    ///
    /// As `row_ids`.
    pub fn position<S: Seal>(&self, pages: &Pages<'_, S>, id: RowId) -> Result<Option<u32>> {
        if id < self.first || id > self.last {
            return Ok(None);
        }
        if self.ids.is_empty() {
            return Ok(u32::try_from(id.saturating_sub(self.first)).ok());
        }
        if !self.by_id.is_empty() {
            return self.position_by_id(pages, id);
        }
        // Ids ascend here, so `id` can be only in the last run whose first
        // id is at most `id`.
        let mut found = None;
        for run in &self.ids {
            let ids = pages.with(run.page, ids_of)?;
            if ids.first().is_some_and(|&f| f > id) {
                break;
            }
            found = ids.binary_search(&id).ok().map(|at| run.first.saturating_add(u32::try_from(at).unwrap_or(u32::MAX)));
        }
        Ok(found)
    }

    /// Whether its rows are in another order than their ids'.
    pub fn sorted(&self) -> bool {
        !self.by_id.is_empty()
    }

    /// The position of row `id`, found by id, if it is there.
    fn position_by_id<S: Seal>(&self, pages: &Pages<'_, S>, id: RowId) -> Result<Option<u32>> {
        for run in &self.by_id {
            let found = pages.with(run.page, |bytes| {
                let (entries, rest) = bytes.as_chunks::<BY_ID>();
                if !rest.is_empty() {
                    return Err(corrupt("a page of positions by id is not whole"));
                }
                let id_of = |e: &[u8; BY_ID]| e.first_chunk::<ID>().map_or(0, |b| u64::from_le_bytes(*b));
                if entries.last().is_none_or(|e| id_of(e) < id) {
                    return Ok(None);
                }
                let at = entries.binary_search_by_key(&id, id_of).ok().and_then(|n| entries.get(n));
                Ok(Some(at.and_then(|e| e.last_chunk::<4>()).map(|b| u32::from_le_bytes(*b))))
            })?;
            if let Some(found) = found {
                return Ok(found);
            }
        }
        Ok(None)
    }

    /// The value of column `column`, of type `t`, of the row at `position`.
    ///
    /// # Errors
    ///
    /// As `Pages::get`, and SQLCODE -916 if its chunk is malformed.
    pub fn value<S: Seal>(&self, pages: &Pages<'_, S>, (column, t): (usize, &DataType), position: u32) -> Result<Value> {
        let zones = self.zones(column)?.ok_or_else(|| corrupt("a column is missing"))?;
        // Its chunks are in the order of their rows, so the one holding
        // the row is found by halving (RULES.md D1091).
        let zone = zones
            .get(zones.partition_point(|z| z.run.first.saturating_add(z.run.rows) <= position))
            .filter(|z| position >= z.run.first)
            .ok_or_else(|| corrupt("a row is in no chunk"))?;
        let at = usize::try_from(position.saturating_sub(zone.run.first)).unwrap_or(usize::MAX);
        pages.with_zone(zone, |bytes| Chunk::parse_of(bytes, zone)?.value(at, t))
    }

    /// \[DESIGN\] (RULES.md D1342) The table of symbols it holds of
    /// column `column`, which each of the column's zones holds too. None of
    /// a column with no chunk coded by one, or whose chunks its header was
    /// read without.
    pub(in crate::engine::columns) fn table(&self, column: usize) -> Option<&Arc<Symbols>> {
        self.columns.get(column)?.as_ref()?.first()?.table.as_ref()
    }

    /// \[DESIGN\] (RULES.md D1342) The bytes the table of symbols of
    /// column `column` takes in its header, which no chunk of the column
    /// holds. It is 0 if it holds none.
    pub fn table_bytes(&self, column: usize) -> usize {
        self.table(column).map_or(0, |table| table.written())
    }
}

/// The ids a page of them holds.
fn ids_of(bytes: &[u8]) -> Result<Vec<RowId>> {
    let (ids, rest) = bytes.as_chunks::<ID>();
    if !rest.is_empty() {
        return Err(corrupt("a page of row ids is not whole"));
    }
    Ok(ids.iter().map(|b| u64::from_le_bytes(*b)).collect())
}

/// Writes `bytes` on a chain of pages and gives its pages, the first
/// first. On failure, none is left allocated.
///
/// # Errors
///
/// The pages'.
pub fn write_chain<S: Seal>(pages: &Pages<'_, S>, bytes: &[u8]) -> Result<Vec<PageId>> {
    let mut written = Vec::new();
    let chain = put_chain(pages, bytes, &mut written);
    if chain.is_err() {
        pages.free(&written);
    }
    chain
}

/// Writes `bytes` on a chain of pages, each page written added to
/// `written`, and gives its pages, the first first.
fn put_chain<S: Seal>(pages: &Pages<'_, S>, bytes: &[u8], written: &mut Vec<PageId>) -> Result<Vec<PageId>> {
    let per_page = pages.capacity.saturating_sub(LINK).max(1);
    let parts: Vec<&[u8]> = bytes.chunks(per_page).collect();
    // Written last first, so each names the one after it.
    let mut chain = Vec::with_capacity(parts.len());
    let mut next = 0_u64;
    for part in parts.iter().rev() {
        let mut content = next.to_le_bytes().to_vec();
        content.extend_from_slice(part);
        let page = pages.put(&content, written)?;
        next = page.0;
        chain.push(page);
    }
    chain.reverse();
    Ok(chain)
}

/// The bytes of the chain whose first page is `first`, and its pages.
///
/// # Errors
///
/// As `Pages::get`, and SQLCODE -916 if a page of it is malformed, or it
/// loops.
pub fn read_chain<S: Seal>(pages: &Pages<'_, S>, first: PageId) -> Result<(Vec<u8>, Vec<PageId>)> {
    let (mut bytes, mut chain) = (Vec::new(), Vec::new());
    let mut at = first.0;
    while at != 0 {
        if chain.contains(&PageId(at)) {
            return Err(corrupt("its header's pages loop"));
        }
        chain.push(PageId(at));
        let content = pages.get(PageId(at))?;
        let (link, rest) = content.split_first_chunk::<LINK>().ok_or_else(|| corrupt("a page of its header is too short"))?;
        bytes.extend_from_slice(rest);
        at = u64::from_le_bytes(*link);
    }
    Ok((bytes, chain))
}

// Unit tests of a group written and read back, by position and by id,
// dense and not, with nulls and long values, of its header after a
// reopen, and of malformed headers refused (RULES.md R-TEST-1, R-TEST-2).
#[cfg(test)]
mod tests;
