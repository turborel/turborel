//! \[DESIGN\] A list that spills (RULES.md D38). Items are appended and
//! held in memory until they pass a number of bytes. Then the segments
//! held are written together as a run of a spill area made when first
//! needed. They are read back a segment at a time, newest or oldest first,
//! or by the segment of an item's place.
//!
//! A mark begins a segment, so the items from it on are taken apart from
//! those before. A run is read back only when they were written in one run
//! with those before. Items that cannot be written stay held, so a list
//! never loses one.
//!
//! Its owner gives the bytes of its items as it writes and reads them. The
//! owners are the transaction coordinator's undo entries, a row store's
//! changes and garbage, the row changes recovery reads from the log, and
//! the rows a cursor or a data-changing statement holds (`exec/held.rs`).

use std::sync::Arc;

use super::{Area, SpillArea, SpillRun, WorkAreas};
use crate::error::{Code, Result, SqlError};
use crate::value::types::TypeRegistry;

/// Where a list spills. It gives the bytes of items a list holds and the
/// work areas its runs are made in, with batches of `batch` bytes. With no
/// work areas a list holds every item.
#[derive(Clone)]
pub struct ListSpace {
    /// The bytes of items held before they are written.
    pub limit: usize,
    /// The bytes of records a run gathers before it writes them.
    pub batch: usize,
    /// The work areas, if it may spill.
    pub areas: Option<Arc<WorkAreas>>,
    /// The types beyond the standard its items may hold values of, read
    /// back by them once spilled.
    pub types: TypeRegistry,
}

impl Default for ListSpace {
    fn default() -> ListSpace {
        ListSpace { limit: usize::MAX, batch: 0, areas: None, types: TypeRegistry::default() }
    }
}

/// A part of a list. Its items are held with their bytes, or written to a
/// run with their count.
enum Segment<T> {
    Held(Vec<T>, usize),
    Spilled(Box<dyn SpillRun>, usize),
}

impl<T> Segment<T> {
    fn len(&self) -> usize {
        match self {
            Segment::Held(items, _) => items.len(),
            Segment::Spilled(_, n) => *n,
        }
    }

    fn held_bytes(&self) -> usize {
        match self {
            Segment::Held(_, bytes) => *bytes,
            Segment::Spilled(..) => 0,
        }
    }
}

/// Where a list spills. It is a space of its own, or one shared by the
/// transactions of one session (`txn/begin.rs`, RULES.md D844). A shared
/// space means making the list refers to no object every session shares.
#[derive(Clone)]
enum Space {
    Own(ListSpace),
    Shared(Arc<ListSpace>),
}

impl std::ops::Deref for Space {
    type Target = ListSpace;

    fn deref(&self) -> &ListSpace {
        match self {
            Space::Own(space) => space,
            Space::Shared(space) => space,
        }
    }
}

/// \[DESIGN\] The list.
pub struct SpillList<T> {
    space: Space,
    /// Its area, made when it first spills.
    area: Option<Box<dyn SpillArea>>,
    segments: Vec<Segment<T>>,
    held: usize,
    count: usize,
}

impl<T: ListItem> Default for SpillList<T> {
    fn default() -> SpillList<T> {
        SpillList::new(ListSpace::default())
    }
}

/// An item of a list, which tells what it holds in memory, near enough.
pub trait ListItem {
    /// Its bytes in memory.
    fn bytes(&self) -> usize;
}

impl<T: ListItem> SpillList<T> {
    /// An empty list, spilling in `space`.
    pub fn new(space: ListSpace) -> SpillList<T> {
        SpillList::in_space(Space::Own(space))
    }

    /// An empty list, spilling in `space`, shared.
    pub fn sharing(space: Arc<ListSpace>) -> SpillList<T> {
        SpillList::in_space(Space::Shared(space))
    }

    fn in_space(space: Space) -> SpillList<T> {
        SpillList { space, area: None, segments: Vec::new(), held: 0, count: 0 }
    }

    /// Where it spills.
    pub fn space(&self) -> &ListSpace {
        &self.space
    }

    /// How many items it has, which is the place of the next.
    pub fn len(&self) -> usize {
        self.count
    }

    /// Whether it has none.
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// The bytes of the items it holds in memory.
    pub fn held(&self) -> usize {
        self.held
    }

    /// The last item, if it is held in memory.
    pub fn last_mut(&mut self) -> Option<&mut T> {
        match self.segments.last_mut() {
            Some(Segment::Held(items, _)) => items.last_mut(),
            Some(Segment::Spilled(..)) | None => None,
        }
    }

    /// Begins a segment, so the items from here on are apart from those
    /// before. Returns the place of the first of them.
    pub fn mark(&mut self) -> usize {
        let begun = match self.segments.last() {
            None => true,
            Some(Segment::Held(items, _)) => items.is_empty(),
            Some(Segment::Spilled(..)) => false,
        };
        if !begun {
            self.segments.push(Segment::Held(Vec::new(), 0));
        }
        self.count
    }

    /// Appends `item`, writing the segments held with `encode` once they
    /// pass the space's bytes.
    ///
    /// # Errors
    ///
    /// The spill area's, and SQLCODE -918 if it cannot be reserved. The item
    /// is appended all the same, held.
    pub fn push(&mut self, item: T, encode: &mut impl FnMut(&T) -> Vec<u8>) -> Result<()> {
        let bytes = item.bytes();
        self.held = self.held.saturating_add(bytes);
        self.count = self.count.saturating_add(1);
        if let Some(Segment::Held(items, held)) = self.segments.last_mut() {
            items.push(item);
            *held = held.saturating_add(bytes);
        } else {
            self.segments.push(Segment::Held(vec![item], bytes));
        }
        if self.held > self.space.limit && self.space.areas.is_some() { self.spill(encode) } else { Ok(()) }
    }

    /// Writes the segments held to runs. Segments one after another go
    /// together in one run, so many segments of a few items each, such as
    /// a statement's, share a run and its pages. A place among them is then
    /// parted by reading the run back (`take_from`). Once a run cannot be
    /// written, the rest stay held.
    fn spill(&mut self, encode: &mut impl FnMut(&T) -> Vec<u8>) -> Result<()> {
        let (mut segments, mut failed) = (Vec::with_capacity(self.segments.len()), None);
        let mut gathered: (Vec<T>, usize) = (Vec::new(), 0);
        for segment in std::mem::take(&mut self.segments) {
            match segment {
                Segment::Held(items, bytes) => {
                    gathered.0.extend(items);
                    gathered.1 = gathered.1.saturating_add(bytes);
                }
                spilled @ Segment::Spilled(..) => {
                    segments.extend(self.gathered(std::mem::take(&mut gathered), &mut *encode, &mut failed));
                    segments.push(spilled);
                }
            }
        }
        segments.extend(self.gathered(gathered, encode, &mut failed));
        self.segments = segments;
        failed.map_or(Ok(()), Err)
    }

    /// The segment of `items`, of `bytes`. It is written to a run unless one
    /// has `failed`, else held, and a new error is kept in `failed`. There
    /// is none if `items` is empty.
    fn gathered(
        &mut self,
        (items, bytes): (Vec<T>, usize),
        encode: &mut impl FnMut(&T) -> Vec<u8>,
        failed: &mut Option<SqlError>,
    ) -> Option<Segment<T>> {
        if items.is_empty() {
            return None;
        }
        if failed.is_some() {
            return Some(Segment::Held(items, bytes));
        }
        match self.written(&items, encode) {
            Ok(run) => {
                self.held = self.held.saturating_sub(bytes);
                Some(Segment::Spilled(run, items.len()))
            }
            Err(e) => {
                *failed = Some(e);
                Some(Segment::Held(items, bytes))
            }
        }
    }

    /// `items` in a new run of its area, made the first time. A list that
    /// lives long, as a transaction's undo entries do, keeps its area. Its
    /// pages are written through the encodings in use as each is written,
    /// so they are encrypted once anything is (RULES.md D48).
    fn written(&mut self, items: &[T], encode: &mut impl FnMut(&T) -> Vec<u8>) -> Result<Box<dyn SpillRun>> {
        let areas = self.space.areas.as_ref().ok_or_else(|| SqlError::new(Code::Api, "[DESIGN] a list that spills has no work areas"))?;
        if self.area.is_none() {
            self.area = Some(areas.area(Area::new(self.space.limit, self.space.batch))?);
        }
        let area = self.area.as_ref().ok_or_else(|| SqlError::new(Code::Api, "[DESIGN] a list's area is gone"))?;
        let mut run = area.run()?;
        for item in items {
            run.push(&encode(item))?;
        }
        Ok(run)
    }

    /// Its items from the `start`th on, taken from it as a list of their
    /// own. A run that `start` cuts across is read back with `decode` first,
    /// so none is taken if it cannot be. A place `mark` gave cuts a run only
    /// when its segment was written in one run with those before (`spill`).
    ///
    /// # Errors
    ///
    /// The spill area's, reading that run, or `decode`'s.
    pub fn take_from(&mut self, start: usize, decode: &(impl Fn(&[u8]) -> Result<T> + Sync)) -> Result<SpillList<T>> {
        let (mut at, mut first) = (0_usize, self.segments.len());
        for (i, segment) in self.segments.iter().enumerate() {
            if at.saturating_add(segment.len()) > start {
                first = i;
                break;
            }
            at = at.saturating_add(segment.len());
        }
        let read = match self.segments.get_mut(first) {
            Some(Segment::Spilled(run, _)) => (at != start).then(|| read_back(run, decode)).transpose()?,
            Some(Segment::Held(..)) | None => None,
        };
        let mut later = self.segments.split_off(first).into_iter();
        let mut tail = SpillList::in_space(self.space.clone());
        if let Some(cut) = later.next() {
            let mut head = match (cut, read) {
                (Segment::Held(items, _), _) | (Segment::Spilled(..), Some(items)) => items,
                (whole @ Segment::Spilled(..), None) => {
                    tail.segments.push(whole);
                    Vec::new()
                }
            };
            let rest = head.split_off(start.saturating_sub(at).min(head.len()));
            if !head.is_empty() {
                let kept = head.iter().map(ListItem::bytes).sum();
                self.segments.push(Segment::Held(head, kept));
            }
            if !rest.is_empty() {
                let taken = rest.iter().map(ListItem::bytes).sum();
                tail.segments.push(Segment::Held(rest, taken));
            }
        }
        tail.segments.extend(later);
        tail.count = self.count.saturating_sub(start.min(self.count));
        self.count = self.count.min(start);
        self.held = self.segments.iter().map(Segment::held_bytes).sum();
        tail.held = tail.segments.iter().map(Segment::held_bytes).sum();
        Ok(tail)
    }

    /// Its segments' items, each segment's in order. The newest segment
    /// comes first if `newest`, else the oldest. A run is read back whole
    /// with `decode` as its segment is reached, its error in its place.
    pub fn into_segments<'a>(
        self,
        newest: bool,
        decode: &'a (impl Fn(&[u8]) -> Result<T> + Sync),
    ) -> impl Iterator<Item = Result<Vec<T>>> + 'a
    where
        T: 'a,
    {
        let mut segments = self.segments;
        if newest {
            segments.reverse();
        }
        segments.into_iter().map(move |segment| read_once(segment, decode))
    }

    /// Its oldest segment's items, taken from it, in order, or none once it
    /// has none. A run is read back once with `decode`, its pages given back
    /// as it is read. A run that cannot be read back is taken all the same,
    /// its error in its items' place.
    pub fn take_oldest(&mut self, decode: &(impl Fn(&[u8]) -> Result<T> + Sync)) -> Option<Result<Vec<T>>> {
        if self.segments.is_empty() {
            return None;
        }
        let segment = self.segments.remove(0);
        self.count = self.count.saturating_sub(segment.len());
        self.held = self.held.saturating_sub(segment.held_bytes());
        Some(read_once(segment, decode))
    }

    /// Where its `place`th item is, or none past its last. An item in a run
    /// is found by the run's segment and its place in it.
    pub fn locate(&self, place: usize) -> Option<Located<'_, T>> {
        let mut at = place;
        for (i, segment) in self.segments.iter().enumerate() {
            if at < segment.len() {
                return Some(match segment {
                    Segment::Held(items, _) => Located::Held(items.get(at)?),
                    Segment::Spilled(..) => Located::Spilled { segment: i, at },
                });
            }
            at = at.saturating_sub(segment.len());
        }
        None
    }

    /// Calls `each` with every item, oldest first, the list kept. Runs are
    /// read back with `decode`, a segment at a time.
    ///
    /// # Errors
    ///
    /// A run's, `decode`'s, or `each`'s.
    pub fn visit(
        &mut self,
        decode: &(impl Fn(&[u8]) -> Result<T> + Sync),
        each: &mut (impl FnMut(&T) -> Result<()> + ?Sized),
    ) -> Result<()> {
        for segment in &mut self.segments {
            match segment {
                Segment::Held(items, _) => items.iter().try_for_each(&mut *each)?,
                Segment::Spilled(run, _) => read_back(run, decode)?.iter().try_for_each(&mut *each)?,
            }
        }
        Ok(())
    }

    /// Calls `each` with the items of every segment, in order, the list
    /// kept. A held segment's are given as they are held, and a run's are
    /// read back.
    ///
    /// # Errors
    ///
    /// The run's, `decode`'s, or `each`'s.
    pub fn visit_slices(
        &mut self,
        decode: &(impl Fn(&[u8]) -> Result<T> + Sync),
        each: &mut (impl FnMut(&[T]) -> Result<()> + ?Sized),
    ) -> Result<()> {
        for segment in &mut self.segments {
            match segment {
                Segment::Held(items, _) => each(items)?,
                Segment::Spilled(run, _) => each(&read_back(run, decode)?)?,
            }
        }
        Ok(())
    }

    /// How many segments it has.
    pub fn segments(&self) -> usize {
        self.segments.len()
    }

    /// The items of its `at`th segment, oldest first, copied, the list kept.
    /// A run is read back with `decode`. There are none past its last
    /// segment.
    ///
    /// # Errors
    ///
    /// The run's, or `decode`'s.
    pub fn segment(&mut self, at: usize, decode: &(impl Fn(&[u8]) -> Result<T> + Sync)) -> Result<Vec<T>>
    where
        T: Clone,
    {
        match self.segments.get_mut(at) {
            Some(Segment::Held(items, _)) => Ok(items.clone()),
            Some(Segment::Spilled(run, _)) => read_back(run, decode),
            None => Ok(Vec::new()),
        }
    }

    /// Calls `each` with every item, newest first, the list kept. Runs are
    /// read back with `decode`, a segment at a time.
    ///
    /// # Errors
    ///
    /// A run's, `decode`'s, or `each`'s.
    pub fn visit_newest(
        &mut self,
        decode: &(impl Fn(&[u8]) -> Result<T> + Sync),
        each: &mut (impl FnMut(&T) -> Result<()> + ?Sized),
    ) -> Result<()> {
        for segment in self.segments.iter_mut().rev() {
            match segment {
                Segment::Held(items, _) => items.iter().rev().try_for_each(&mut *each)?,
                Segment::Spilled(run, _) => read_back(run, decode)?.iter().rev().try_for_each(&mut *each)?,
            }
        }
        Ok(())
    }

    /// Appends the items of `other` after its own, as they are, held or in
    /// their runs.
    pub fn append(&mut self, other: SpillList<T>) {
        self.held = self.held.saturating_add(other.held);
        self.count = self.count.saturating_add(other.count);
        self.segments.extend(other.segments);
        // A run holds what it needs of its area. The other's area is kept
        // only if this list has none.
        if self.area.is_none() {
            self.area = other.area;
        }
    }
}

/// Where an item of a list is (`SpillList::locate`).
pub enum Located<'a, T> {
    /// Held in memory.
    Held(&'a T),
    /// In the run of its `segment`th segment, the `at`th item there.
    Spilled {
        /// The segment.
        segment: usize,
        /// Its place in the segment.
        at: usize,
    },
}

/// The items of `segment`, a run's read back once with `decode`.
fn read_once<T>(segment: Segment<T>, decode: &(impl Fn(&[u8]) -> Result<T> + Sync)) -> Result<Vec<T>> {
    match segment {
        Segment::Held(items, _) => Ok(items),
        Segment::Spilled(run, _) => run.into_records().and_then(|records| records.map(|r| r.and_then(|record| decode(&record))).collect()),
    }
}

/// The items of `run`, read back with `decode`, the run kept.
fn read_back<T>(run: &mut Box<dyn SpillRun>, decode: &(impl Fn(&[u8]) -> Result<T> + Sync)) -> Result<Vec<T>> {
    run.records()?.map(|record| record.and_then(|r| decode(&r))).collect()
}

// Unit tests of segments, marks and reading back (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
