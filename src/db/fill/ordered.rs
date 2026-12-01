//! \[DESIGN\] A fill of a method whose load is not cut at its sort (RULES.md
//! D1525). Each part is a morsel of a run (`exec/parallel/run.rs`), whose
//! worker makes its entries and holds them. The thread filling the index
//! takes the parts' entries in their order, as one thread reading them
//! would, and hands them to the method's load, so the index is the one that
//! load makes of them alone, whatever the degree. A run takes no more than
//! its window of morsels past the one its reader waits for, so each part
//! held has that window's share of MEMORY.WORK_BYTES, and one that grows
//! past its share is written to a spill area as it goes on.
//!
//! A method whose add is split in two (`Index::prepared_load`) has the
//! first half of each entry's add done by the worker making it, and the
//! second by the thread filling the index, in the same order (RULES.md
//! D1528), or by the fill's workers in pieces of it (`fill/pieces.rs`,
//! RULES.md D1568). The entries spilled are made ready by that thread as
//! it reads them, so the work area bounds what is held either way.
//!
//! A method whose load takes every entry before it writes any
//! (`Index::spread_load`) is handed them so, with the fill's workers to run
//! the pieces of its passes on, once the parts are read (`fill/spread.rs`,
//! RULES.md D1569).
//!
//! The first error, in the parts' order, is raised after the entries
//! before it have been taken, as one thread reading them raises it.

use std::sync::Arc;

use super::State;
use super::parts::Parts;
use super::pieces::{FillPieces, Via};
use super::spread::Workers;
use crate::error::{Code, Result, SqlError};
use crate::exec::{Morsels, Work, morsel_window};
use crate::index::{Index, Key, LoadKind, Prepared, PreparedLoad, SpreadLoad};
use crate::spill::{Area, Records, SpillArea, SpillRun, WorkAreas, record_row, row_bytes, row_record};
use crate::storage::RowId;
use crate::value::types::TypeRegistry;

/// Bytes of a row id at the head of a spilled entry's record.
const ROW_ID: usize = 8;

/// An entry of a part, as its worker holds it.
enum Item {
    /// An entry as made.
    Entry(Key, RowId),
    /// An entry made ready to add (`PreparedLoad::prepare`).
    Ready(Prepared),
}

/// The items of a part held in memory, then, past its share, the rest of
/// its entries in a run of a spill area, each a record of its row id and
/// its key.
struct Held {
    kept: Vec<Item>,
    spilled: Option<(Box<dyn SpillArea>, Box<dyn SpillRun>)>,
}

/// The items of a part in their order, as the fill's reader takes them.
type Items = Box<dyn Iterator<Item = Result<Item>> + Send>;

/// The record of the entry of `row` under `key`.
fn record_of(key: &Key, row: RowId) -> Vec<u8> {
    let mut record = row.to_be_bytes().to_vec();
    record.extend_from_slice(&row_record(&key.0));
    record
}

/// The entry of `record`, its key's values of types beyond the standard
/// found among `types`.
///
/// # Errors
///
/// SQLCODE -916 if it is not an entry's record.
fn entry_of(record: &[u8], types: &TypeRegistry) -> Result<Item> {
    let malformed = || SqlError::new(Code::Corrupt, "[DESIGN] a spilled index entry is malformed");
    let (row, key) = record.split_at_checked(ROW_ID).ok_or_else(malformed)?;
    let row = <[u8; ROW_ID]>::try_from(row).map(RowId::from_be_bytes).map_err(|_| malformed())?;
    Ok(Item::Entry(Key(record_row(key, types)?), row))
}

impl Held {
    /// Its items, in the order they were made.
    ///
    /// # Errors
    ///
    /// The spill area's.
    fn into_items(self, types: &TypeRegistry) -> Result<Items> {
        let kept = self.kept.into_iter().map(Ok);
        let Some((area, run)) = self.spilled else { return Ok(Box::new(kept)) };
        let records: Records = run.into_records()?;
        let types = types.clone();
        // The area is held until its run is read.
        let spilled = records.map(move |record| {
            let _area = &area;
            record.and_then(|r| entry_of(&r, &types))
        });
        Ok(Box::new(kept.chain(spilled)))
    }
}

/// The items of part `n` of `parts`, each made ready by `ready` if given,
/// held in memory up to `share`'s bytes, the rest in a spill area of
/// `areas`, and how many entries there are.
///
/// # Errors
///
/// The part's, `ready`'s and the spill area's.
fn part(parts: &Parts, n: usize, (areas, share): (&WorkAreas, Area), ready: Option<&dyn PreparedLoad>) -> Result<(Held, u64)> {
    let mut held = Held { kept: Vec::new(), spilled: None };
    let (mut bytes, mut made) = (0_usize, 0_u64);
    for entry in parts.entries(n) {
        let (key, row) = entry?;
        made = made.saturating_add(1);
        if let Some((_, run)) = held.spilled.as_mut() {
            run.push(&record_of(&key, row))?;
            continue;
        }
        let item = match ready {
            Some(ready) => Item::Ready(ready.prepare((key, row))?),
            None => Item::Entry(key, row),
        };
        bytes = bytes.saturating_add(item_bytes(&item));
        held.kept.push(item);
        if bytes > share.bytes {
            let area = areas.area(share)?;
            let run = area.run()?;
            held.spilled = Some((area, run));
        }
    }
    Ok((held, made))
}

/// About the bytes `item` holds.
fn item_bytes(item: &Item) -> usize {
    match item {
        Item::Entry(key, _) => row_bytes(&key.0).saturating_add(ROW_ID),
        Item::Ready(ready) => ready.bytes(),
    }
}

/// The items of every part in order, as the fill's reader takes them,
/// each looking first at the stop.
struct InOrder {
    morsels: Morsels<(Held, u64)>,
    current: Items,
    parts: Arc<Parts>,
    types: TypeRegistry,
    made: u64,
}

impl Iterator for InOrder {
    type Item = Result<Item>;

    fn next(&mut self) -> Option<Result<Item>> {
        loop {
            if let Some(item) = self.current.next() {
                return Some(self.parts.checked().and(item));
            }
            let (held, made) = match self.morsels.next()? {
                Ok(done) => done,
                Err(e) => return Some(Err(e)),
            };
            self.made = self.made.saturating_add(made);
            match held.into_items(&self.types) {
                Ok(items) => self.current = items,
                Err(e) => return Some(Err(e)),
            }
        }
    }
}

/// Fills `index` by its load of `kind` of `parts`, read on up to `degree`
/// threads, in a work area as `area` asks. It gives the entries it made.
///
/// # Errors
///
/// The first part's to fail, the work area's and the index's.
pub(super) fn fill(
    st: &State,
    (index, parts): (&Arc<dyn Index>, &Arc<Parts>),
    (degree, kind): (usize, LoadKind),
    area: Area,
) -> Result<u64> {
    let share = Area::new(area.bytes.checked_div(morsel_window(degree)).unwrap_or(area.bytes), area.batch);
    let work: Work<(Held, u64)> = {
        let (index, parts, areas) = (Arc::clone(index), Arc::clone(parts), Arc::clone(&st.work));
        Box::new(move |n| part(&parts, n, (&areas, share), index.prepared_load(kind)))
    };
    let morsels = Morsels::stopped(st, parts.stop.clone(), (parts.len(), degree), work, None);
    let mut items = InOrder { morsels, current: Box::new(std::iter::empty()), parts: Arc::clone(parts), types: st.types.clone(), made: 0 };
    match (index.prepared_load(kind), index.spread_load(kind)) {
        (Some(ready), _) => {
            let pieces = FillPieces {
                workers: Workers { st, stop: parts.stop.clone(), degree },
                index: Arc::clone(index),
                kind,
                via: Via::Prepared,
            };
            add_each(ready, &mut items, (&pieces, area))?;
        }
        (None, Some(spread)) => {
            let workers = Workers { st, stop: parts.stop.clone(), degree };
            spread_each(spread, kind, (&mut items, (&st.work, area)), &workers)?;
        }
        (None, None) => load(index, kind, (&mut items, (&st.work, area)))?,
    }
    Ok(items.made)
}

/// Hands `spread`'s load of `kind` the entries of `items`, in a work area
/// of `areas` as `area` asks, its pieces run by `workers` (RULES.md D1569).
///
/// # Errors
///
/// The items' and the index's.
fn spread_each(
    spread: &dyn SpreadLoad,
    kind: LoadKind,
    (items, work): (&mut InOrder, (&WorkAreas, Area)),
    workers: &Workers<'_>,
) -> Result<()> {
    let mut entries = items.map(unready);
    spread.load_spread(kind, &mut entries, work, workers)
}

/// The entry of an item as made, never one made ready, which only a
/// method that makes entries ready is handed.
///
/// # Errors
///
/// The item's, and SQLCODE -910 for an entry made ready.
fn unready(item: Result<Item>) -> Result<(Key, RowId)> {
    match item? {
        Item::Entry(key, row) => Ok((key, row)),
        Item::Ready(_) => Err(SqlError::new(Code::Api, "[DESIGN] an entry made ready is loaded by a method that makes none ready")),
    }
}

/// Adds each of `items`, as `ready`'s method adds entries made ready, its
/// pieces run by `pieces` in the fill's work area `area`, making ready
/// those spilled.
///
/// # Errors
///
/// The items' and the index's.
fn add_each(ready: &dyn PreparedLoad, items: &mut InOrder, (pieces, area): (&FillPieces<'_>, Area)) -> Result<()> {
    let mut prepared = items.map(|item| match item? {
        Item::Ready(prepared) => Ok(prepared),
        Item::Entry(key, row) => ready.prepare((key, row)),
    });
    ready.add_all(&mut prepared, (pieces, area))
}

/// Hands `index`'s load of `kind` the entries of `items`, in a work area of
/// `areas` as `area` asks.
///
/// # Errors
///
/// The items' and the index's.
fn load(index: &Arc<dyn Index>, kind: LoadKind, (items, (areas, area)): (&mut InOrder, (&WorkAreas, Area))) -> Result<()> {
    let mut entries = items.map(unready);
    match kind {
        LoadKind::Whole => index.load(&mut entries, (areas, area)),
        LoadKind::BesideWriters => index.load_beside_writers(&mut entries, (areas, area)),
    }
}

/// The entries of part `n` of `parts` as `part` holds them, unready, read
/// back, and whether some were spilled.
///
/// # Errors
///
/// As `part` and `Held::into_items`.
#[cfg(test)]
pub(super) fn part_entries(parts: &Parts, n: usize, work: (&WorkAreas, Area), types: &TypeRegistry) -> Result<(bool, Vec<(Key, RowId)>)> {
    let (held, _) = part(parts, n, work, None)?;
    let spilled = held.spilled.is_some();
    let entries = held.into_items(types)?.map(|item| match item? {
        Item::Entry(key, row) => Ok((key, row)),
        Item::Ready(_) => Err(SqlError::new(Code::Api, "made ready")),
    });
    Ok((spilled, entries.collect::<Result<_>>()?))
}
