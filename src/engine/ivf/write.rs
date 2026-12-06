//! \[DESIGN\] IVF changes, written through to pages (RULES.md D98). The
//! vector_standard's R14.5 says "IVF assigns to nearest centroid".
//! An insert of an entry held counts it once more in place. Else it is
//! appended to the list of the centroid nearest its stored vector. A
//! remove counts it once less, and a count of none is a tombstone. Each
//! change is written to its pages after memory is reserved and before
//! memory changes, so a failed change makes none (RULES.md D19). An entry's stored bytes and list are worked
//! out by the codec and metric before the lock is taken (R-ERR-4).

use std::sync::Arc;

use super::lists::{self, List};
use super::{F32_BYTES, Ivf, LOCATE_BYTES, Shape, State, contended, kmeans, place, place_key, unplace};
use crate::disk::buffer::{BufferPool, FileId};
use crate::disk::pager::PageId;
use crate::engine::hnsw::random::vector_hash;
use crate::engine::hnsw::{Metric, TRIES, grow};
use crate::error::Result;
use crate::sync::{lock, read, write};
use crate::vector::kernels::squared_norm;

/// Where an entry is, by its list, page and slot, and its count.
#[derive(Debug, Clone, Copy)]
pub struct Found {
    pub list: usize,
    pub page: PageId,
    pub slot: usize,
    pub count: u32,
}

/// An entry looked for, by its row, vector hash and stored bytes.
pub type Wanted<'a> = (u64, u64, &'a [u8]);

impl Shape {
    /// What an entry of `vector` stores. `payload` gets its floats' bytes
    /// or its code, and `stored` the vector those stand for.
    pub fn payload(&self, vector: &[f32], (payload, stored): (&mut Vec<u8>, &mut Vec<f32>)) {
        payload.clear();
        stored.clear();
        let Some(codec) = &self.codec else {
            for x in vector {
                payload.extend_from_slice(&x.to_bits().to_le_bytes());
            }
            stored.extend_from_slice(vector);
            return;
        };
        payload.resize(codec.code_bytes(), 0);
        codec.encode(vector, payload);
        stored.resize(vector.len(), 0.0);
        codec.decode(payload, stored);
    }

    /// The list of the centroid nearest `stored`, or the only list if
    /// untrained.
    pub fn assign(&self, metric: &Metric, stored: &[f32]) -> usize {
        self.nearest(metric, stored).0
    }

    /// The list of the centroid nearest `stored` and its distance, or the
    /// only list and 0 if untrained.
    fn nearest(&self, metric: &Metric, stored: &[f32]) -> (usize, f32) {
        if self.centroids.is_empty() {
            return (0, 0.0_f32);
        }
        kmeans::nearest(metric, &self.centroids, stored.len(), stored)
    }
}

impl State {
    /// The entry `wanted` in list `list`, if held. The map finds it, or a
    /// scan of the list does for a key the map does not hold alone.
    pub fn find(&self, (pool, file): (&BufferPool, FileId), wanted: Wanted<'_>, list: usize, buf: &mut Vec<u8>) -> Result<Option<Found>> {
        let key = place_key(wanted.0, wanted.1);
        if let Some((at, page)) = self.locate.get(&key).copied().map(unplace) {
            lists::read_page(pool, file, page, buf)?;
            if let Some((slot, count)) = slot_of(buf, self.shape.layout.width, wanted) {
                return Ok(Some(Found { list: at, page, slot, count }));
            }
        }
        if !self.collided.contains(&key) {
            return Ok(None);
        }
        let Some(head) = self.lists.get(list).map(|l| l.head) else { return Ok(None) };
        let mut next = Some(head);
        while let Some(page) = next {
            next = lists::read_page(pool, file, page, buf)?;
            if let Some((slot, count)) = slot_of(buf, self.shape.layout.width, wanted) {
                return Ok(Some(Found { list, page, slot, count }));
            }
        }
        Ok(None)
    }

    /// Notes an entry of key `key` appended to list `list` at `page`.
    pub fn located(&mut self, key: u64, list: usize, page: PageId) {
        match place(list, page).filter(|_| !self.locate.contains_key(&key)) {
            Some(packed) => {
                self.locate.insert(key, packed);
            }
            None => {
                self.collided.insert(key);
            }
        }
    }

    /// Appends a new entry of `row`, counted `count`, to list `at`, and
    /// counts it live in the list and the index and notes its place. The
    /// list's covering radius grows to `reach`, the entry's distance from
    /// its centroid, first, so a search that reads the entry finds the
    /// list open (`covered.rs`).
    ///
    /// # Errors
    ///
    /// The buffer pool's; SQLCODE -916 if there is no list `at`. Nothing is
    /// appended then.
    pub fn append_new(
        &mut self,
        (pool, file): (&BufferPool, FileId),
        (row, count, hash): (u64, u32, u64),
        (payload, stored, reach): (&[u8], &[f32], f32),
        at: usize,
    ) -> Result<()> {
        let layout = self.shape.layout;
        self.shape.cover(at, reach);
        let mut entry = Vec::with_capacity(layout.width);
        lists::entry(&mut entry, (row, count, hash), (payload, squared_norm(stored)));
        let mut list: List = *self.lists.get(at).ok_or_else(|| super::corrupt("a list is missing"))?;
        let page = lists::append(pool, file, (&layout, &mut list), &entry)?;
        list.live = list.live.saturating_add(1);
        if let Some(slot) = self.lists.get_mut(at) {
            *slot = list;
        }
        self.live = self.live.saturating_add(1);
        self.located(place_key(row, hash), at, page);
        Ok(())
    }

    /// Changes list `at`'s and the index's counts for an entry whose
    /// count was `before`, changed up if `up`. Only a tombstone revived or
    /// an entry made one changes them.
    fn counted(&mut self, at: usize, before: u32, up: bool) {
        let revived = up && before == 0;
        let buried = !up && before == 1;
        if !(revived || buried) {
            return;
        }
        let (live, dead) = (&mut self.live, &mut self.dead);
        let list = self.lists.get_mut(at);
        if revived {
            *live = live.saturating_add(1);
            *dead = dead.saturating_sub(1);
            if let Some(l) = list {
                l.live = l.live.saturating_add(1);
                l.dead = l.dead.saturating_sub(1);
            }
        } else {
            *live = live.saturating_sub(1);
            *dead = dead.saturating_add(1);
            if let Some(l) = list {
                l.live = l.live.saturating_sub(1);
                l.dead = l.dead.saturating_add(1);
            }
        }
    }
}

/// The slot and count of the entry `wanted` in a list page's entries.
pub fn slot_of(entries: &[u8], width: usize, (row, hash, payload): Wanted<'_>) -> Option<(usize, u32)> {
    crate::index::visited(entries.len().checked_div(width).unwrap_or(0));
    entries.chunks_exact(width).enumerate().find_map(|(slot, e)| {
        let (r, count, h) = lists::fields(e)?;
        (r == row && h == hash && e.get(lists::ENTRY_HEAD..) == Some(payload)).then_some((slot, count))
    })
}

/// An entry's stored bytes, the vector they stand for, its list and its
/// distance from the list's centroid, worked out with no lock held from a
/// shape, and a page buffer.
#[derive(Default)]
struct Placed {
    payload: Vec<u8>,
    stored: Vec<f32>,
    list: usize,
    reach: f32,
    buf: Vec<u8>,
}

impl Ivf {
    /// The state's shape now.
    ///
    /// # Errors
    ///
    /// A poisoned lock.
    pub(super) fn snapshot(&self) -> Result<Arc<Shape>> {
        Ok(Arc::clone(&read(&self.inner.state)?.shape))
    }

    /// Where `vector` goes in `shape`, put in `p` as its stored bytes and
    /// list. The codec and metric work it out with no lock held (R-ERR-4).
    fn place(&self, shape: &Shape, vector: &[f32], p: &mut Placed) {
        shape.payload(vector, (&mut p.payload, &mut p.stored));
        (p.list, p.reach) = shape.nearest(&self.inner.metric, &p.stored);
    }

    /// Adds one entry of `row` under `vector`. Its place is worked out with
    /// no lock held. It is then written under the lock if training has not
    /// replaced that shape meanwhile, and worked out again if it has.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 for a vector of the wrong length or a metric giving
    /// no finite distance, or an index retrained under it time after
    /// time; -918 if the budget refuses its memory; the buffer pool's. A
    /// failed insert adds nothing.
    pub fn insert(&self, vector: &[f32], row: u64) -> Result<()> {
        let inner = &*self.inner;
        inner.metric.check(vector, inner.dims)?;
        let hash = vector_hash(vector);
        let mut p = Placed::default();
        for _ in 0..TRIES {
            let shape = self.snapshot()?;
            self.place(&shape, vector, &mut p);
            let mut state = write(&inner.state)?;
            if !Arc::ptr_eq(&state.shape, &shape) {
                continue;
            }
            return self.insert_placed(&mut state, (row, hash), &mut p);
        }
        Err(contended())
    }

    /// \[DESIGN\] (RULES.md D1565) Adds an entry of each row of `run`
    /// under its vector, in order. Each is placed with no lock held, as by
    /// `insert`, and the run is written under one hold of the lock, so a
    /// fill's workers inserting at once take it once a run.
    ///
    /// # Errors
    ///
    /// As `insert`. The entries added before the error stay added.
    pub fn insert_run(&self, run: &[(Vec<f32>, u64)]) -> Result<()> {
        let inner = &*self.inner;
        let mut placed = Vec::with_capacity(run.len());
        for (vector, row) in run {
            inner.metric.check(vector, inner.dims)?;
            placed.push((*row, vector_hash(vector), Placed::default()));
        }
        for _ in 0..TRIES {
            let shape = self.snapshot()?;
            for ((vector, _), (_, _, p)) in run.iter().zip(placed.iter_mut()) {
                self.place(&shape, vector, p);
            }
            let mut state = write(&inner.state)?;
            if !Arc::ptr_eq(&state.shape, &shape) {
                continue;
            }
            return placed.iter_mut().try_for_each(|(row, hash, p)| self.insert_placed(&mut state, (*row, *hash), p));
        }
        Err(contended())
    }

    /// Adds an entry of `row` and `hash`, placed as `p`, to `state`.
    fn insert_placed(&self, state: &mut State, (row, hash): (u64, u64), p: &mut Placed) -> Result<()> {
        let inner = &*self.inner;
        let pages = (&*inner.pool, inner.file);
        let at = p.list;
        let layout = state.shape.layout;
        if let Some(found) = state.find(pages, (row, hash, &p.payload), at, &mut p.buf)? {
            let before = lists::count(pages.0, pages.1, (&layout, found.page, found.slot), true)?;
            state.counted(found.list, before, true);
            state.changes = state.changes.wrapping_add(1);
            return Ok(());
        }
        grow(&mut *lock(&inner.memory)?, LOCATE_BYTES)?;
        if let Err(error) = state.append_new(pages, (row, 1, hash), (&p.payload, &p.stored, p.reach), at) {
            // A failed append locates no entry, so the room counted for it goes.
            let mut memory = lock(&inner.memory)?;
            memory.1 = memory.1.saturating_sub(LOCATE_BYTES);
            return Err(error);
        }
        state.changes = state.changes.wrapping_add(1);
        Ok(())
    }

    /// Takes back one entry of `row` under `vector`, if there is one.
    ///
    /// # Errors
    ///
    /// The buffer pool's; a failed remove takes back nothing; SQLCODE
    /// -910 for an index retrained under it time after time.
    pub fn remove(&self, vector: &[f32], row: u64) -> Result<()> {
        let inner = &*self.inner;
        if vector.len() != inner.dims {
            return Ok(());
        }
        let hash = vector_hash(vector);
        let mut p = Placed::default();
        for _ in 0..TRIES {
            let shape = self.snapshot()?;
            self.place(&shape, vector, &mut p);
            let mut state = write(&inner.state)?;
            if !Arc::ptr_eq(&state.shape, &shape) {
                continue;
            }
            let pages = (&*inner.pool, inner.file);
            let found = state.find(pages, (row, hash, &p.payload), p.list, &mut p.buf)?;
            let Some(found) = found.filter(|f| f.count > 0) else { return Ok(()) };
            let before = lists::count(pages.0, pages.1, (&state.shape.layout, found.page, found.slot), false)?;
            state.counted(found.list, before, false);
            state.changes = state.changes.wrapping_add(1);
            return Ok(());
        }
        Err(contended())
    }

    /// Whether `row` has an entry under `vector`, as `rows` would give it.
    /// The map of entries finds its page, so it reads one page however many
    /// entries its list holds, and its list only for a key the map does
    /// not hold alone (RULES.md D2753).
    ///
    /// # Errors
    ///
    /// The buffer pool's; a poisoned lock; SQLCODE -910 for an index
    /// retrained under it time after time.
    pub fn holds(&self, vector: &[f32], row: u64) -> Result<bool> {
        let inner = &*self.inner;
        if vector.len() != inner.dims {
            return Ok(false);
        }
        let hash = vector_hash(vector);
        let mut p = Placed::default();
        for _ in 0..TRIES {
            let shape = self.snapshot()?;
            self.place(&shape, vector, &mut p);
            let state = read(&inner.state)?;
            if !Arc::ptr_eq(&state.shape, &shape) {
                continue;
            }
            let found = state.find((&*inner.pool, inner.file), (row, hash, &p.payload), p.list, &mut p.buf)?;
            return Ok(found.is_some_and(|f| f.count > 0));
        }
        Err(contended())
    }

    /// The rows with an entry under `vector`, each once. Its list is read
    /// with no lock held, and its shape is kept so its pages are not freed.
    ///
    /// # Errors
    ///
    /// The buffer pool's; a poisoned lock.
    pub fn rows(&self, vector: &[f32]) -> Result<Vec<u64>> {
        let inner = &*self.inner;
        if vector.len() != inner.dims {
            return Ok(Vec::new());
        }
        let hash = vector_hash(vector);
        let shape = self.snapshot()?;
        let mut p = Placed::default();
        self.place(&shape, vector, &mut p);
        let Some(head) = shape.heads.get(p.list).copied() else { return Ok(Vec::new()) };
        let mut rows = Vec::new();
        lists::walk(&inner.pool, inner.file, (head, shape.layout.width), &mut p.buf, &mut |_, _, e| {
            crate::index::visited(1);
            let matching = lists::fields(e).filter(|(_, count, h)| *count > 0 && *h == hash);
            if let Some((found, _, _)) = matching.filter(|_| e.get(lists::ENTRY_HEAD..) == Some(p.payload.as_slice())) {
                rows.push(found);
            }
            Ok(())
        })?;
        rows.sort_unstable();
        rows.dedup();
        Ok(rows)
    }

    /// Its live entries and tombstones.
    ///
    /// # Errors
    ///
    /// A poisoned lock.
    pub fn counts(&self) -> Result<(u64, u64)> {
        let state = read(&self.inner.state)?;
        Ok((state.live, state.dead))
    }

    /// Its lists, and whether it keeps codes.
    ///
    /// # Errors
    ///
    /// A poisoned lock.
    pub fn shape(&self) -> Result<(usize, bool)> {
        let state = read(&self.inner.state)?;
        Ok((state.lists.len(), state.shape.codec.is_some()))
    }
}

/// The floats of a stored full vector's bytes, into `out`.
pub fn floats_of(bytes: &[u8], out: &mut [f32]) {
    for (o, b) in out.iter_mut().zip(bytes.as_chunks::<F32_BYTES>().0) {
        *o = f32::from_bits(u32::from_le_bytes(*b));
    }
}
