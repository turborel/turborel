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
//! The first error, in the parts' order, is raised after the entries
//! before it have been taken, as one thread reading them raises it.

use std::sync::Arc;

use super::State;
use super::parts::Parts;
use crate::error::{Code, Result, SqlError};
use crate::exec::{Morsels, Work, morsel_window};
use crate::index::{Index, Key, LoadKind};
use crate::spill::{Area, Records, SpillArea, SpillRun, WorkAreas, record_row, row_bytes, row_record};
use crate::storage::RowId;
use crate::value::types::TypeRegistry;

/// Bytes of a row id at the head of a spilled entry's record.
const ROW_ID: usize = 8;

/// The entries of one part, as its worker holds them.
enum Held {
    /// In memory.
    Kept(Vec<(Key, RowId)>),
    /// In a run of a spill area, each a record of its row id and its key.
    Spilled(Box<dyn SpillArea>, Box<dyn SpillRun>),
}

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
fn entry_of(record: &[u8], types: &TypeRegistry) -> Result<(Key, RowId)> {
    let malformed = || SqlError::new(Code::Corrupt, "[DESIGN] a spilled index entry is malformed");
    let (row, key) = record.split_at_checked(ROW_ID).ok_or_else(malformed)?;
    let row = <[u8; ROW_ID]>::try_from(row).map(RowId::from_be_bytes).map_err(|_| malformed())?;
    Ok((Key(record_row(key, types)?), row))
}

impl Held {
    /// Its entries, in the order they were made.
    ///
    /// # Errors
    ///
    /// The spill area's.
    fn into_entries(self, types: &TypeRegistry) -> Result<Box<dyn Iterator<Item = Result<(Key, RowId)>> + Send>> {
        match self {
            Held::Kept(entries) => Ok(Box::new(entries.into_iter().map(Ok))),
            Held::Spilled(area, run) => {
                let records: Records = run.into_records()?;
                let types = types.clone();
                // The area is held until its run is read.
                Ok(Box::new(records.map(move |record| {
                    let _area = &area;
                    record.and_then(|r| entry_of(&r, &types))
                })))
            }
        }
    }
}

/// The entries of part `n` of `parts`, held in memory up to `share`'s bytes,
/// then in a spill area of `areas`, and how many there are.
///
/// # Errors
///
/// The part's and the spill area's.
fn part(parts: &Parts, n: usize, (areas, share): (&WorkAreas, Area)) -> Result<(Held, u64)> {
    let (mut kept, mut bytes, mut made) = (Vec::new(), 0_usize, 0_u64);
    let mut spilled: Option<(Box<dyn SpillArea>, Box<dyn SpillRun>)> = None;
    for entry in parts.entries(n) {
        let (key, row) = entry?;
        made = made.saturating_add(1);
        if let Some((_, run)) = spilled.as_mut() {
            run.push(&record_of(&key, row))?;
            continue;
        }
        bytes = bytes.saturating_add(row_bytes(&key.0)).saturating_add(ROW_ID);
        kept.push((key, row));
        if bytes > share.bytes {
            let area = areas.area(share)?;
            let mut run = area.run()?;
            for (key, row) in kept.drain(..) {
                run.push(&record_of(&key, row))?;
            }
            spilled = Some((area, run));
        }
    }
    Ok((spilled.map_or(Held::Kept(kept), |(area, run)| Held::Spilled(area, run)), made))
}

/// The entries of every part in order, as the fill's reader takes them,
/// each looking first at the stop.
struct Entries {
    morsels: Morsels<(Held, u64)>,
    current: Box<dyn Iterator<Item = Result<(Key, RowId)>> + Send>,
    parts: Arc<Parts>,
    types: TypeRegistry,
    made: u64,
}

impl Iterator for Entries {
    type Item = Result<(Key, RowId)>;

    fn next(&mut self) -> Option<Result<(Key, RowId)>> {
        loop {
            if let Some(entry) = self.current.next() {
                return Some(self.parts.checked().and(entry));
            }
            let (held, made) = match self.morsels.next()? {
                Ok(done) => done,
                Err(e) => return Some(Err(e)),
            };
            self.made = self.made.saturating_add(made);
            match held.into_entries(&self.types) {
                Ok(entries) => self.current = entries,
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
        let (parts, areas) = (Arc::clone(parts), Arc::clone(&st.work));
        Box::new(move |n| part(&parts, n, (&areas, share)))
    };
    let morsels = Morsels::stopped(st, parts.stop.clone(), (parts.len(), degree), work, None);
    let mut entries =
        Entries { morsels, current: Box::new(std::iter::empty()), parts: Arc::clone(parts), types: st.types.clone(), made: 0 };
    let work = (&*st.work, area);
    match kind {
        LoadKind::Whole => index.load(&mut entries, work)?,
        LoadKind::BesideWriters => index.load_beside_writers(&mut entries, work)?,
    }
    Ok(entries.made)
}

/// The entries of part `n` of `parts` as `part` holds them, read back, and
/// whether they were spilled.
///
/// # Errors
///
/// As `part` and `Held::into_entries`.
#[cfg(test)]
pub(super) fn part_entries(parts: &Parts, n: usize, work: (&WorkAreas, Area), types: &TypeRegistry) -> Result<(bool, Vec<(Key, RowId)>)> {
    let (held, _) = part(parts, n, work)?;
    let spilled = matches!(held, Held::Spilled(..));
    Ok((spilled, held.into_entries(types)?.collect::<Result<_>>()?))
}
