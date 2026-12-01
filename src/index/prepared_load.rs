//! \[DESIGN\] An index's adds split into the work that reads and the work
//! that writes (RULES.md D1528). A method whose load of a kind adds each
//! entry as a writer adds one, and whose add first does work that writes
//! nothing, as a full-text index reads its document into its terms, gives
//! that split here (`Index::prepared_load`). A parallel fill then does the
//! first part on its workers, each entry's as its part is read, and the
//! second on the one thread filling the index, each entry in the order one
//! thread reads them (`db/fill/ordered.rs`). So the index is the one the
//! method's own load makes, whatever the degree. The contract test is
//! `test/integration/parallel_builds.rs`.

use std::any::Any;

use crate::error::{Code, Result, SqlError};
use crate::index::{Key, LoadKind};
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
}

/// `load` if `kind` is a load beside writers, for a method whose whole load
/// is not one add after another, as one cut at its sort.
pub fn beside_only(kind: LoadKind, load: &dyn PreparedLoad) -> Option<&dyn PreparedLoad> {
    (kind == LoadKind::BesideWriters).then_some(load)
}
