//! \[DESIGN\] A fill of a method whose load is cut at its sort (RULES.md
//! D1521, D1522). The fill runs as many runs as its degree, each on a
//! thread of its own. A run takes the next part not taken, by one atomic
//! step, as a morsel is taken (RULES.md D290), makes the records of its
//! entries (`SortedLoad::records`) and goes on to the next, until none is
//! left. So the parts even out among the threads, and a run's records are
//! sorted as they come within its share of MEMORY.WORK_BYTES, spilling
//! past it (`spill::sorted_records`). The shares together are the work
//! area one sort by one thread would have.
//!
//! The runs merged (`spill::merged_records`) are the records one sort of
//! them all would give, as records alike are the same bytes, so the method
//! builds the index from the one order it builds from alone.
//!
//! A method whose load may take each run apart (`SortedLoad::loads_runs`)
//! has each worker load its own run once it is sorted, beside the others,
//! and nothing is merged (RULES.md D1566). A b-tree beside writers so loads
//! its records as many runs of sorted inserts at once.
//!
//! A method whose writes from the merged order are cut into pieces
//! (`SortedLoad::load_pieces`) has them run on the fill's workers, through
//! the fill's reference to the index (RULES.md D1568).
//!
//! A part that fails stops every run past it, and the error raised is that
//! of the first part to fail, the first one thread reading the parts in
//! turn would meet. Parts before it are read to their end, so a failure
//! of theirs is found. A run with nothing left gives what it holds.

use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use super::State;
use super::parts::Parts;
use super::spread::Workers;
use crate::engine::spread::Spread;
use crate::error::{Code, Result, SqlError};
use crate::exec::{Morsels, Work};
use crate::index::{Index, Job, Key, LoadKind, Pieces, SortedLoad};
use crate::spill::{Area, Records, WorkAreas, merged_records, sorted_records};
use crate::storage::RowId;
use crate::sync::lock_builtin;

/// The parts a fill's runs share: the next one to take, and the first that
/// failed.
#[derive(Default)]
struct Shared {
    next: AtomicUsize,
    failed: Failed,
}

/// \[DESIGN\] The first part to fail, by its number, and its error.
pub(super) struct Failed {
    /// The number of the first part that failed, or `usize::MAX`.
    at: AtomicUsize,
    first: Mutex<Option<(usize, SqlError)>>,
}

impl Default for Failed {
    fn default() -> Self {
        Failed { at: AtomicUsize::new(usize::MAX), first: Mutex::new(None) }
    }
}

impl Failed {
    /// Notes that part `part` failed with `error`, kept if no part before
    /// it failed.
    pub(super) fn fail(&self, part: usize, error: SqlError) {
        self.at.fetch_min(part, Ordering::AcqRel);
        let mut first = lock_builtin(&self.first);
        if first.as_ref().is_none_or(|(at, _)| part < *at) {
            *first = Some((part, error));
        }
    }

    /// Whether part `part` is past one that failed, and so not read.
    pub(super) fn past(&self, part: usize) -> bool {
        part > self.at.load(Ordering::Acquire)
    }

    /// Whether any part failed.
    pub(super) fn any(&self) -> bool {
        self.at.load(Ordering::Acquire) != usize::MAX
    }

    /// The error of the first part that failed, if one did.
    pub(super) fn first(&self) -> Option<SqlError> {
        lock_builtin(&self.first).take().map(|(_, e)| e)
    }
}

/// The entries of a part, as they are made.
pub(super) type PartEntries<'a> = Box<dyn Iterator<Item = Result<(Key, RowId)>> + 'a>;

/// The error of a method that gave no sorted load to fill by.
fn not_sorted() -> SqlError {
    SqlError::new(Code::Api, "[DESIGN] an index filled by its sorted load gives none")
}

/// Fills `index`, whose load of `kind` is cut at its sort, of `parts` on up
/// to `degree` threads, in a work area as `area` asks. It gives the entries
/// it made.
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
    let load = index.sorted_load(kind).ok_or_else(not_sorted)?;
    let shared = Arc::new(Shared::default());
    let share = Area::new(area.bytes.checked_div(degree).unwrap_or(area.bytes), area.batch);
    let work: Work<(Option<Records>, u64)> = {
        let (index, parts, shared, areas) = (Arc::clone(index), Arc::clone(parts), Arc::clone(&shared), Arc::clone(&st.work));
        Box::new(move |_| {
            let own = index.sorted_load(kind).ok_or_else(not_sorted)?;
            let (records, made) = run(own, &parts, &shared, (&areas, share))?;
            if !own.loads_runs(kind) {
                return Ok((Some(records), made));
            }
            // [DESIGN] RULES.md D1566. Its own run loaded by each worker.
            if !shared.failed.any() {
                own.load_sorted(checked(&parts, records), kind, (&areas, share))?;
            }
            Ok((None, made))
        })
    };
    let mut runs = Vec::new();
    let mut entries = 0_u64;
    for done in Morsels::stopped(st, parts.stop.clone(), (degree, degree), work, None) {
        // A run's own failure, as of its spill area, comes after a part's.
        let (records, made) = done.map_err(|e| shared.failed.first().unwrap_or(e))?;
        runs.extend(records);
        entries = entries.saturating_add(made);
    }
    if let Some(e) = shared.failed.first() {
        return Err(e);
    }
    if !load.loads_runs(kind) {
        let pieces = FillPieces { workers: Workers { st, stop: parts.stop.clone(), degree }, index: Arc::clone(index), kind };
        load.load_pieces(checked(parts, merged_records(runs)?), kind, (&st.work, area), &pieces)?;
    }
    Ok(entries)
}

/// \[DESIGN\] (RULES.md D1568) The fill's workers, running the pieces of
/// the jobs `index`'s sorted load of `kind` cuts its writes into. Each
/// piece is run through the fill's own reference to the index, so a load
/// that holds no reference to itself hands its pieces to other threads.
pub(super) struct FillPieces<'a> {
    pub(super) workers: Workers<'a>,
    pub(super) index: Arc<dyn Index>,
    pub(super) kind: LoadKind,
}

impl Pieces for FillPieces<'_> {
    fn degree(&self) -> usize {
        self.workers.degree()
    }

    fn each(&self, job: Arc<Job>, count: usize) -> Result<()> {
        let (index, kind) = (Arc::clone(&self.index), self.kind);
        self.workers.each(count, Arc::new(move |n| index.sorted_load(kind).ok_or_else(not_sorted)?.piece(&*job, n)))
    }
}

/// `records`, each looking first at the stop of `parts`, if any.
fn checked(parts: &Arc<Parts>, records: Records) -> Records {
    let parts = Arc::clone(parts);
    Box::new(records.map(move |record| parts.checked().and(record)))
}

/// One run: the records of each part it takes, sorted in an area of
/// `work`, and the entries it made.
///
/// # Errors
///
/// The work area's. A part's failure is noted in `shared`, and ends the run.
fn run(load: &dyn SortedLoad, parts: &Parts, shared: &Shared, (areas, share): (&WorkAreas, Area)) -> Result<(Records, u64)> {
    let made = Cell::new(0_u64);
    let mut part: Option<(usize, PartEntries<'_>)> = None;
    let mut held = Vec::new().into_iter();
    let mut records = std::iter::from_fn(|| {
        loop {
            if let Some(record) = held.next() {
                return Some(Ok(record));
            }
            if part.is_none() {
                let n = shared.next.fetch_add(1, Ordering::AcqRel);
                if n >= parts.len() {
                    return None;
                }
                part = Some((n, Box::new(parts.entries(n))));
            }
            let (n, entries) = part.as_mut()?;
            let n = *n;
            if shared.failed.past(n) {
                return None;
            }
            let Some(entry) = entries.next() else {
                part = None;
                continue;
            };
            let mut out = Vec::new();
            if let Err(e) = entry.and_then(|(key, row)| load.records((&key, row), (areas, share), &mut out)) {
                shared.failed.fail(n, e);
                return None;
            }
            made.set(made.get().saturating_add(1));
            held = out.into_iter();
        }
    });
    let sorted = sorted_records(areas, share, &mut records)?;
    Ok((sorted, made.get()))
}
