//! \[DESIGN\] An index loaded from records sorted bytewise, its load cut at
//! that sort (RULES.md D1521). Such a method makes some records of each
//! entry, sorts them all in a work area (`spill::sorted_records`) and builds
//! itself from them in order. Cut there, the records are made and sorted by
//! many threads at once, each a run of its own, and the runs merged
//! (`spill::merged_records`) give the one order the method builds from. So
//! a parallel fill (`db/fill.rs`) writes the index once, in order, from one
//! thread, as a load by one thread would.

use std::sync::{Arc, Mutex};

use super::{Job, Key, Pieces};
use crate::engine::tree::{BLinkTree, Leaves};
use crate::error::{Code, Result, SqlError};
use crate::spill::{Area, Records, WorkAreas};
use crate::storage::RowId;
use crate::sync::lock;

/// \[DESIGN\] (RULES.md D1568) The part of a record by which a load's
/// records are cut into ranges. Records alike in it are of one entry, or
/// change one together, so they fall in one range.
pub type Cut = fn(&[u8]) -> &[u8];

/// \[DESIGN\] What a load fills, and so which loads a method may cut at its
/// sort.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadKind {
    /// An empty index that nothing else reads or writes meanwhile
    /// (`Index::load`).
    Whole,
    /// An index that writers may change meanwhile, as a CREATE INDEX build
    /// fills it (`Index::load_beside_writers`).
    BesideWriters,
}

/// \[DESIGN\] (RULES.md D1521) A load cut at its sort. `Index::load` of an
/// index that gives one for `LoadKind::Whole` is `load_sorted` of the
/// records of every entry, sorted bytewise. One that gives one for
/// `LoadKind::BesideWriters` is filled beside writers so too, and keeps
/// every entry they make meanwhile, as `Index::load_beside_writers` keeps
/// them.
///
/// Contract (RULES.md R-SAFE-3, checked for every built-in method that has
/// one by `test/integration/parallel_builds.rs`): `records` may be called
/// from many threads at once, and depends on its entry alone, so the
/// records of a set of entries are the same however they are shared among
/// threads. `load_sorted` is called once, from one thread, after every
/// `records` call has returned, unless `loads_runs` says it may be called
/// of each run at once.
pub trait SortedLoad: Send + Sync {
    /// Pushes onto `out` the records of `entry`, a key and its row, in
    /// any order. Work it sorts of its own goes in an area of `work`.
    ///
    /// # Errors
    ///
    /// The entry's, as its key is not one the index holds, and the work
    /// area's.
    fn records(&self, entry: (&Key, RowId), work: (&WorkAreas, Area), out: &mut Vec<Vec<u8>>) -> Result<()>;

    /// Builds the index from `sorted`, the records of every entry in
    /// bytewise order, as a load of `kind` fills it.
    ///
    /// # Errors
    ///
    /// The records' own, the work area's and the index's storage's.
    fn load_sorted(&self, sorted: Records, kind: LoadKind, work: (&WorkAreas, Area)) -> Result<()>;

    /// \[DESIGN\] (RULES.md D1566) Whether a fill may call `load_sorted` of
    /// `kind` once for each of its runs, from many threads at once, each
    /// run's records in order and the runs' keys among one another's, in
    /// place of once of them all merged. Records alike in two runs then
    /// come in two calls. By default not.
    fn loads_runs(&self, kind: LoadKind) -> bool {
        let _ = kind;
        false
    }

    /// \[DESIGN\] (RULES.md D1568) How a fill may cut the records of a load
    /// of `kind` into ranges of their keys, each sorted apart and handed to
    /// `load_ranges`, if it may. By default it may not.
    fn cut(&self, kind: LoadKind) -> Option<Cut> {
        let _ = kind;
        None
    }

    /// \[DESIGN\] (RULES.md D1568) Builds the index from `ranges`, each the
    /// records of a range of keys in bytewise order, every record of one
    /// range sorting before the next range's by `cut`, as `load_sorted` of
    /// them all builds it. Its pieces are run by `pieces`. By default
    /// `load_sorted` of the ranges one after another.
    ///
    /// # Errors
    ///
    /// As `load_sorted`, and the pieces'.
    fn load_ranges(&self, ranges: Vec<Records>, kind: LoadKind, work: (&WorkAreas, Area), pieces: &dyn Pieces) -> Result<()> {
        let _ = pieces;
        self.load_sorted(Box::new(ranges.into_iter().flatten()), kind, work)
    }

    /// \[DESIGN\] (RULES.md D1568) `load_sorted`, its pieces run by
    /// `pieces`. By default `load_sorted` on the calling thread.
    ///
    /// # Errors
    ///
    /// As `load_sorted`, and the pieces'.
    fn load_sorted_on(&self, sorted: Records, kind: LoadKind, work: (&WorkAreas, Area), pieces: &dyn Pieces) -> Result<()> {
        let _ = pieces;
        self.load_sorted(sorted, kind, work)
    }

    /// \[DESIGN\] (RULES.md D1568) Runs piece `n` of `job`, which its load
    /// made, on any thread, beside the other pieces of it. By default it
    /// has none.
    ///
    /// # Errors
    ///
    /// The piece's own, and SQLCODE -910 for a job it did not make.
    fn piece(&self, job: &Job, n: usize) -> Result<()> {
        let _ = (job, n);
        Err(SqlError::new(Code::Api, "[DESIGN] an index ran a piece of a sorted load it made none of"))
    }
}

/// \[DESIGN\] (RULES.md D1568) Ranges of a tree's entries loaded apart,
/// what each range is loaded of, its records or their sorting, and then
/// the leaves its piece made of it.
pub struct RangeJob<S = Records> {
    records: Vec<Mutex<Option<S>>>,
    leaves: Vec<Mutex<Option<Leaves>>>,
}

impl<S: Send + 'static> RangeJob<S> {
    /// The job of loading `ranges`.
    pub fn new(ranges: Vec<S>) -> RangeJob<S> {
        let leaves = ranges.iter().map(|_| Mutex::new(None)).collect();
        RangeJob { records: ranges.into_iter().map(|range| Mutex::new(Some(range))).collect(), leaves }
    }

    /// Runs piece `n`, the leaves `load` makes of range `n`'s records.
    ///
    /// # Errors
    ///
    /// `load`'s, and SQLCODE -910 for a piece it has not or one run twice.
    pub fn run(&self, n: usize, load: impl FnOnce(S) -> Result<Leaves>) -> Result<()> {
        let records = lock(self.records.get(n).ok_or_else(unmade)?)?.take().ok_or_else(unmade)?;
        let made = load(records)?;
        *lock(self.leaves.get(n).ok_or_else(unmade)?)? = Some(made);
        Ok(())
    }

    /// Runs every piece of `job` by `pieces`, and joins their leaves into
    /// `tree`, empty (`BLinkTree::join`).
    ///
    /// # Errors
    ///
    /// The pieces' and the tree's, and SQLCODE -910 for a piece that made
    /// no leaves.
    pub fn joined(job: Arc<RangeJob<S>>, pieces: &dyn Pieces, tree: &BLinkTree) -> Result<()> {
        let count = job.records.len();
        pieces.each(Arc::<RangeJob<S>>::clone(&job), count)?;
        let made = job.leaves.iter().map(|leaves| lock(leaves)?.take().ok_or_else(unmade)).collect::<Result<Vec<Leaves>>>()?;
        tree.join(made)
    }
}

/// \[DESIGN\] (RULES.md D1568) The bounds of `ranges` ranges of `keys`, a
/// sample of a load's keys cut: as many less one evenly spaced among them
/// once they are sorted, none twice.
pub fn bounds_of(mut keys: Vec<Vec<u8>>, ranges: usize) -> Vec<Vec<u8>> {
    keys.sort_unstable();
    let mut bounds: Vec<Vec<u8>> =
        (1..ranges).filter_map(|n| keys.get(n.saturating_mul(keys.len()).checked_div(ranges)?).cloned()).collect();
    bounds.dedup();
    bounds
}

/// The range of `bounds` that `key` goes in, the one after every bound at
/// or before it.
pub fn range_of(bounds: &[Vec<u8>], key: &[u8]) -> usize {
    bounds.partition_point(|bound| bound.as_slice() <= key)
}

/// The error of a range a piece did not load.
fn unmade() -> SqlError {
    SqlError::new(Code::Api, "[DESIGN] a range of a sorted load was not loaded once")
}

/// `index`'s load of `entries` cut at its sort, by one thread, sorted in an
/// area of `work`, as `Index::load` of a method that has one runs.
///
/// # Errors
///
/// As `SortedLoad::records`, `sorted_records` and `SortedLoad::load_sorted`.
pub fn load_by_one(
    index: &dyn SortedLoad,
    entries: &mut dyn Iterator<Item = Result<(Key, RowId)>>,
    (kind, (areas, area)): (LoadKind, (&WorkAreas, Area)),
) -> Result<()> {
    let mut held: std::vec::IntoIter<Vec<u8>> = Vec::new().into_iter();
    let mut records = std::iter::from_fn(|| {
        loop {
            if let Some(record) = held.next() {
                return Some(Ok(record));
            }
            let mut out = Vec::new();
            let made = entries.next()?.and_then(|(key, row)| index.records((&key, row), (areas, area), &mut out));
            if let Err(e) = made {
                return Some(Err(e));
            }
            held = out.into_iter();
        }
    });
    let sorted = crate::spill::sorted_records(areas, area, &mut records)?;
    index.load_sorted(sorted, kind, (areas, area))
}

/// `load` if `kind` is a whole load, for a method whose tree is loaded in
/// order only while it is empty (`BLinkTree::load`), and so has no sorted
/// load beside writers.
pub fn whole_only(kind: LoadKind, load: &dyn SortedLoad) -> Option<&dyn SortedLoad> {
    (kind == LoadKind::Whole).then_some(load)
}
