//! \[DESIGN\] An index filled in parallel, by morsels on the database's
//! workers (RULES.md D1520 to D1528, D1565, D1569). Every fill of an index from its
//! table's versions runs here, a CREATE INDEX build's beside writers
//! (`Index::load_beside_writers`) and a whole load's (`Index::load`), as
//! recovery rebuilds an index while the database is opened.
//!
//! The versions are cut into parts (`fill/parts.rs`), the morsels of the
//! table's split (`TableStorage::split_versions`) of about
//! EXECUTOR.MORSEL_ROWS rows each, or each partition's of a global index.
//! Workers read the parts at the build's snapshot and make the entries the
//! index holds of them (`IndexDesc::holds`). The index is then written in
//! one of three ways.
//!
//! * A method whose load is cut at its sort (`Index::sorted_load`) has its
//!   records made and sorted by each worker into a run of its own, within
//!   its share of MEMORY.WORK_BYTES and spilling past it as a sort does.
//!   The runs merged give the one order it builds from (`fill/sorted.rs`).
//! * A method whose structure takes adds at once (`Index::concurrent_load`)
//!   has each worker add the entries it makes, beside the others, and the
//!   thread filling it ends the load (`fill/concurrent.rs`).
//! * Any other method is handed its entries in the order one thread reads
//!   them, each part's made by a worker and held, or spilled past its share,
//!   until its turn (`fill/ordered.rs`). A load that takes every entry
//!   before it writes any may run the pieces of its passes on the fill's
//!   workers (`fill/spread.rs`).
//!
//! The index is the one a fill on one thread makes, whatever the degree,
//! or, for a structure that depends on the order its adds meet in, one
//! holding the entries that fill holds.
//! EXECUTOR.DEGREE bounds the threads, as it bounds a statement's, and a
//! table of fewer rows than EXECUTOR.PARALLEL_MIN_ROWS is filled by its
//! own thread alone. A statement's fill takes these settings as its
//! session has them and is stopped by its cancel (`asking`). A fill no
//! statement asked, as recovery's, takes the database's.
//!
//! Each fill is noted, and the database tells it as `Event::IndexBuilt`
//! once the change that made it is done (`built`).

mod concurrent;
mod ordered;
mod parts;
mod pieces;
mod ranged;
mod sorted;
mod spread;

use std::cell::RefCell;
use std::sync::Arc;

use parts::Parts;

use super::State;
use crate::catalog::IndexDesc;
use crate::error::Result;
use crate::exec::progress::INDEX_BUILD;
use crate::index::{Index, LoadKind};
use crate::physical::workers_of;
use crate::settings::{EXECUTOR_DEGREE, EXECUTOR_MORSEL_ROWS, EXECUTOR_PARALLEL_MIN_ROWS};
use crate::txn::{Stop, Timestamp};

/// What a statement asks of the fills it runs, as its session's settings
/// say, and what stops them.
#[derive(Clone)]
pub(in crate::db) struct Asked {
    /// EXECUTOR.DEGREE.
    degree: usize,
    /// EXECUTOR.MORSEL_ROWS.
    morsel: usize,
    /// EXECUTOR.PARALLEL_MIN_ROWS.
    least: usize,
    stop: Option<Arc<Stop>>,
    /// Whether its builds yield to a definition of their table, which then
    /// stops them by `stop` (RULES.md D4288).
    yields: bool,
}

impl Asked {
    /// What `st`'s settings ask, the fills stopped by `stop`, if given.
    pub(in crate::db) fn of(st: &State, stop: Option<Arc<Stop>>) -> Asked {
        let count = |key| st.settings.count(key);
        Asked {
            degree: count(EXECUTOR_DEGREE),
            morsel: count(EXECUTOR_MORSEL_ROWS).max(1),
            least: count(EXECUTOR_PARALLEL_MIN_ROWS),
            stop,
            yields: false,
        }
    }

    /// \[DESIGN\] (RULES.md D4288) As `of`, the builds asked yielding to a
    /// definition of their table, which stops them by `stop`.
    pub(in crate::db) fn yielding(st: &State, stop: Arc<Stop>) -> Asked {
        Asked { yields: true, ..Asked::of(st, Some(stop)) }
    }

    /// The threads a fill of `parts` takes. It is EXECUTOR.DEGREE, or
    /// every worker for 0, as a statement's degree is (RULES.md D291),
    /// and no more than the parts. A table of fewer rows than
    /// EXECUTOR.PARALLEL_MIN_ROWS takes 1.
    fn degree(&self, st: &State, parts: &Parts) -> usize {
        if parts.rows() < self.least {
            return 1;
        }
        let workers = workers_of(st);
        let most = match self.degree {
            0 => workers,
            n => n.min(workers.max(1)),
        };
        most.min(parts.len()).max(1)
    }
}

/// \[DESIGN\] (RULES.md D1526) What a fill did, which the database tells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::db) struct Built {
    /// The index filled.
    pub(in crate::db) index: String,
    /// The threads it took at most, its own among them.
    pub(in crate::db) workers: usize,
    /// The parts its versions were cut into.
    pub(in crate::db) parts: usize,
    /// The entries it made.
    pub(in crate::db) entries: u64,
}

thread_local! {
    /// What the statement this thread runs asks of its fills, if any.
    static ASKED: RefCell<Option<Asked>> = const { RefCell::new(None) };
    /// The fills this thread did and has not told.
    static BUILT: RefCell<Vec<Built>> = const { RefCell::new(Vec::new()) };
}

/// Puts back what a statement asked before, as dropped.
struct Back(Option<Asked>);

impl Drop for Back {
    fn drop(&mut self) {
        let before = self.0.take();
        // A thread ending as it drops has nothing left to ask.
        let _ = ASKED.try_with(|a| a.replace(before));
    }
}

/// `run`, the fills on this thread asked as `asked` says, what was asked
/// before put back after, as it is if `run` panics. A statement run by
/// another, as CREATE LABEL INDEX runs a CREATE INDEX of each table, is
/// asked as the outer one is.
pub(in crate::db) fn asking<T>(asked: Asked, run: impl FnOnce() -> T) -> T {
    if ASKED.try_with(|a| a.borrow().is_some()).unwrap_or(false) {
        return run();
    }
    let before = ASKED.try_with(|a| a.replace(Some(asked))).ok().flatten();
    let _back = Back(before);
    run()
}

/// What stops the build this thread runs, if it yields to a definition of
/// its table (`Asked::yielding`).
pub(in crate::db) fn yields() -> Option<Arc<Stop>> {
    ASKED.try_with(|a| a.borrow().as_ref().filter(|a| a.yields).and_then(|a| a.stop.clone())).ok().flatten()
}

/// The fills done on this thread since this was last asked, taken.
pub(in crate::db) fn built() -> Vec<Built> {
    BUILT.try_with(RefCell::take).unwrap_or_default()
}

impl State {
    /// Fills `index` with an entry for each version of each row of `ix`'s
    /// table that readers may still see, of commits at or before `as_of`,
    /// as a load of `kind` (see the module's documentation). Keys the index
    /// does not hold are left out (`IndexDesc::holds`).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the table or a partition has no storage. SQLCODE
    /// -920 if the statement asking is canceled. The table's, the index's
    /// and the work area's, the first in the order one thread reads the
    /// versions.
    pub(super) fn fill_by_parts(&self, index: &Arc<dyn Index>, ix: &IndexDesc, (as_of, kind): (Timestamp, LoadKind)) -> Result<()> {
        let asked = ASKED.try_with(|a| a.borrow().clone()).ok().flatten().unwrap_or_else(|| Asked::of(self, None));
        let parts = Arc::new(Parts::of(self, ix, as_of, (asked.morsel, asked.stop.clone()))?);
        let degree = asked.degree(self, &parts);
        // [EXTENSION] Its rows read, counted across its threads, are its statement's progress (RULES.md D2643).
        let estimated = u64::try_from(parts.rows()).ok();
        let watched = asked.stop.as_ref().map(|stop| stop.activity().watch_one(INDEX_BUILD, (estimated, degree), &self.ran.pace));
        if let Some(rows) = watched.as_ref().and_then(crate::exec::progress::Held::first) {
            parts.watch.give(rows);
        }
        let area = self.load_area();
        let entries = if index.sorted_load(kind).is_some() {
            sorted::fill(self, (index, &parts), (degree, kind), area)?
        } else if index.concurrent_load(kind).is_some() {
            concurrent::fill(self, (index, &parts), (degree, kind))?
        } else {
            ordered::fill(self, (index, &parts), (degree, kind), area)?
        };
        let built = Built { index: ix.name.clone(), workers: degree, parts: parts.len(), entries };
        // A thread ending as it fills has no change left to tell it of.
        let _ = BUILT.try_with(|b| b.borrow_mut().push(built));
        Ok(())
    }
}

// Unit tests of a fill's degree, its parts, its runs and their spill
// (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
