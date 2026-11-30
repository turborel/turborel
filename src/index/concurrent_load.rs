//! \[DESIGN\] A load whose adds run on many threads at once (RULES.md
//! D1530). A method whose structure takes concurrent adds, and whose build
//! is a run of adds that each searches what is there before it writes, as
//! a graph of vectors links each node to its nearest, gives such a load
//! here (`Index::concurrent_load`). A parallel fill then has each of its
//! workers add the entries of the parts it takes, beside the others, and
//! ends the load on the thread filling the index (`db/fill/concurrent.rs`).
//! The index holds the entries a load by one thread holds, though its
//! structure depends on the order the adds met in. The contract test is
//! `test/integration/parallel_builds.rs`.

use crate::error::Result;
use crate::index::{Key, LoadKind};
use crate::storage::RowId;

/// \[DESIGN\] (RULES.md D1530) A load of a kind whose adds may run at once.
///
/// Contract (RULES.md R-SAFE-3). `add` may be called from many threads at
/// once, and adds its entry as the method's load of that kind adds it.
/// `finish` is called once, from one thread, after every `add` has
/// returned, and does what that load does once its entries are added.
pub trait ConcurrentLoad: Send + Sync {
    /// Adds `entry`, a key and its row, beside other threads adding theirs.
    ///
    /// # Errors
    ///
    /// The entry's, as its key is not one the index holds, and the index's
    /// storage's.
    fn add(&self, entry: (Key, RowId)) -> Result<()>;

    /// Ends the load of `kind` once every entry is added.
    ///
    /// # Errors
    ///
    /// The index's storage's, and a check of its entries the load makes.
    fn finish(&self, kind: LoadKind) -> Result<()>;
}
