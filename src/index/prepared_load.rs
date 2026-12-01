//! \[DESIGN\] An index's adds split into the work that reads and the work
//! that writes (RULES.md D1528). A method whose load of a kind adds each
//! entry as a writer adds one, and whose add first does work that writes
//! nothing, as a full-text index reads its document into its terms, gives
//! that split here (`Index::prepared_load`). A parallel fill then does the
//! first part on its workers, each entry's as its part is read, and the
//! second on the one thread filling the index, each entry in the order one
//! thread reads them (`db/fill/ordered.rs`). So the index is the one the
//! method's own load makes, whatever the degree. A method may cut that
//! second part into pieces the fill's workers run at once
//! (`PreparedLoad::add_all`, RULES.md D1568), so long as what they write
//! is what the adds in turn write. The contract test is
//! `test/integration/parallel_builds.rs`.

use std::any::Any;
use std::sync::Arc;

use crate::error::{Code, Result, SqlError};
use crate::index::{Key, LoadKind};
use crate::spill::Area;
use crate::storage::RowId;

/// \[DESIGN\] The work of adding an entry done ahead, which writes nothing,
/// and about how many bytes it holds.
pub struct Prepared {
    work: Box<dyn Any + Send>,
    bytes: usize,
}

impl Prepared {
    /// `work` done ahead, holding about `bytes` bytes.
    pub fn new<T: Any + Send>(work: T, bytes: usize) -> Prepared {
        Prepared { work: Box::new(work), bytes }
    }

    /// About how many bytes it holds.
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// The work, of the type its method made it of.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if it is of another type, made by another method.
    pub fn work<T: Any>(self) -> Result<T> {
        self.work
            .downcast::<T>()
            .map(|work| *work)
            .map_err(|_| SqlError::new(Code::Api, "[DESIGN] an entry made ready by one index method is added by another"))
    }
}

/// \[DESIGN\] (RULES.md D1528) An index's add of an entry split in two.
/// `add_prepared` of what `prepare` made of an entry adds it as
/// `Index::insert` does, and its load of the kind it is given for adds
/// each entry so.
pub trait PreparedLoad: Send + Sync {
    /// The work of adding `entry`, a key and its row, that writes nothing.
    /// It runs on any thread, beside others preparing their entries.
    ///
    /// # Errors
    ///
    /// The entry's, as its key is not one the index holds.
    fn prepare(&self, entry: (Key, RowId)) -> Result<Prepared>;

    /// Adds the entry `prepared` was made of, as `Index::insert` adds it.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if another method made it; the index's storage's.
    fn add_prepared(&self, prepared: Prepared) -> Result<()>;

    /// \[DESIGN\] (RULES.md D1568) Adds every entry `prepared` gives, made
    /// ready in the order one thread reads them, as `add_prepared` of each
    /// in turn adds them. It may cut the writes into pieces `pieces` runs
    /// at once (`PreparedLoad::piece`), so long as the index is the one the
    /// adds in turn make, and hold what `area`, the fill's work area,
    /// bounds. By default `add_prepared` of each, on the calling thread.
    ///
    /// # Errors
    ///
    /// The entries', and as `add_prepared`.
    fn add_all(&self, prepared: &mut dyn Iterator<Item = Result<Prepared>>, (pieces, area): (&dyn Pieces, Area)) -> Result<()> {
        let _ = (pieces, area);
        for ready in prepared {
            self.add_prepared(ready?)?;
        }
        Ok(())
    }

    /// \[DESIGN\] (RULES.md D1568) Runs piece `n` of `job`, which its
    /// `add_all` made, on any thread, beside the other pieces of it. By
    /// default it has none.
    ///
    /// # Errors
    ///
    /// The piece's own, and SQLCODE -910 for a job it did not make.
    fn piece(&self, job: &Job, n: usize) -> Result<()> {
        let _ = (job, n);
        Err(SqlError::new(Code::Api, "[DESIGN] an index ran a piece of a job it made none of"))
    }
}

/// \[DESIGN\] (RULES.md D1568) A job a load cuts into pieces, the writes
/// its pieces make and where they leave what they give.
pub type Job = dyn Any + Send + Sync;

/// \[DESIGN\] (RULES.md D1568) The threads a load's pieces run on.
///
/// Contract (RULES.md R-SAFE-3). `each` runs `PreparedLoad::piece` of
/// `job` and each number below `count`, each once, of the load that asked,
/// on up to `degree` threads at once, and returns once none runs. Past a
/// piece that fails it may leave the pieces after it unrun, and it gives
/// the error of the first, in number order, to fail.
pub trait Pieces {
    /// The threads it runs pieces on at most, 1 or more.
    fn degree(&self) -> usize;

    /// Runs each piece of `job` below `count`.
    ///
    /// # Errors
    ///
    /// The first piece's to fail, and SQLCODE -920 if the statement that
    /// asked is canceled.
    fn each(&self, job: Arc<Job>, count: usize) -> Result<()>;

    /// Starts each piece of `job` below `count`, run beside what the caller
    /// does next, until it ends them (`Begun::end`). One that runs no piece
    /// beside its caller runs them here, as `each` does.
    ///
    /// # Errors
    ///
    /// As `each`, here or when they are ended.
    fn begin(&self, job: Arc<Job>, count: usize) -> Result<Begun> {
        self.each(job, count)?;
        Ok(Begun::done())
    }
}

/// \[DESIGN\] (RULES.md D1568) Pieces started, running beside their
/// caller until it ends them. Dropped unended, the pieces not yet taken
/// are left unrun and those running are waited for.
pub struct Begun(Option<Box<dyn Iterator<Item = Result<()>>>>);

impl Begun {
    /// Pieces all run already.
    pub fn done() -> Begun {
        Begun(None)
    }

    /// The pieces whose outcomes `running` gives, in number order.
    pub fn of(running: Box<dyn Iterator<Item = Result<()>>>) -> Begun {
        Begun(Some(running))
    }

    /// Waits for every piece to end.
    ///
    /// # Errors
    ///
    /// The first piece's to fail, in number order.
    pub fn end(self) -> Result<()> {
        self.0.map_or(Ok(()), |mut running| running.try_for_each(|ran| ran))
    }
}

/// \[DESIGN\] (RULES.md D1568) Every piece of a load run in turn on the
/// calling thread, as a load by one thread runs them.
pub struct InTurn<'a>(pub &'a dyn PreparedLoad);

impl Pieces for InTurn<'_> {
    fn degree(&self) -> usize {
        1
    }

    fn each(&self, job: Arc<Job>, count: usize) -> Result<()> {
        (0..count).try_for_each(|n| self.0.piece(&*job, n))
    }
}

/// `load` if `kind` is a load beside writers, for a method whose whole load
/// is not one add after another, as one cut at its sort.
pub fn beside_only(kind: LoadKind, load: &dyn PreparedLoad) -> Option<&dyn PreparedLoad> {
    (kind == LoadKind::BesideWriters).then_some(load)
}
