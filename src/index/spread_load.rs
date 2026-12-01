//! \[DESIGN\] A whole load whose passes run on a fill's workers (RULES.md
//! D1569). A method whose build takes every entry before it writes any, as
//! an IVF index trains its centroids on them and a DiskANN graph links
//! them by Vamana's passes, gives such a load here (`Index::spread_load`).
//! A parallel fill hands it the entries in the order one thread reads
//! them, as any load of D1527 is handed them, and with them the fill's
//! workers as a `Spread` (`db/fill/spread.rs`), which its passes run their
//! pieces on. A load so cut builds the index its own load builds, at any
//! degree, or one that holds the same entries. The contract test is
//! `test/integration/parallel_builds.rs`.

use crate::engine::spread::Spread;
use crate::error::Result;
use crate::index::{Key, LoadKind};
use crate::spill::{Area, WorkAreas};
use crate::storage::RowId;

/// \[DESIGN\] (RULES.md D1569) A load of a kind whose passes a fill's
/// workers run.
///
/// Contract (RULES.md R-SAFE-3). `load_spread` does what the method's load
/// of `kind` does, `Index::load` for a whole load, and may run the pieces
/// of its work on `spread`'s threads. It is called once, from one thread.
pub trait SpreadLoad: Send + Sync {
    /// Adds every entry of `entries` as the load of `kind` adds them, in a
    /// work area of `work`, its pieces run by `spread`.
    ///
    /// # Errors
    ///
    /// As the method's load of `kind`, and those of `spread`'s pieces.
    fn load_spread(
        &self,
        kind: LoadKind,
        entries: &mut dyn Iterator<Item = Result<(Key, RowId)>>,
        work: (&WorkAreas, Area),
        spread: &dyn Spread,
    ) -> Result<()>;
}
