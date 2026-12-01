//! \[DESIGN\] An index loaded from records sorted bytewise, its load cut at
//! that sort (RULES.md D1521). Such a method makes some records of each
//! entry, sorts them all in a work area (`spill::sorted_records`) and builds
//! itself from them in order. Cut there, the records are made and sorted by
//! many threads at once, each a run of its own, and the runs merged
//! (`spill::merged_records`) give the one order the method builds from. So
//! a parallel fill (`db/fill.rs`) writes the index once, in order, from one
//! thread, as a load by one thread would.

use super::Key;
use crate::error::Result;
use crate::spill::{Area, Records, WorkAreas};
use crate::storage::RowId;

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
