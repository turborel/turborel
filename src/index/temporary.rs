//! \[DESIGN\] How an index method serves a temporary table (RULES.md D49):
//! each session's instance of the table's rows has its own entries of
//! each index, made in the instance's pages, which go with it. A method
//! declares it can make them (`IndexMethod::temporary_indexes`); of one
//! that cannot, CREATE INDEX of a temporary table is refused, and a UNIQUE
//! constraint's index of one is a btree's (`db/temporary/storage.rs`).
//!
//! The built-in methods but the XML methods, `inverted` and `hybrid` make
//! them, each a method of its kind in the instance's pages.

use std::sync::Arc;

use super::{
    AdjacencyMethod, BTreeMethod, DiskAnnMethod, FullTextMethod, HashMethod, HnswMethod, Index, IndexMethod, IvfMethod, JsonMethod,
    KeyProjection, LabelsMethod, RTreeMethod, ReachabilityMethod,
};
use crate::catalog::{IndexDesc, TableDesc};
use crate::disk::buffer::{BufferPool, FileId};
use crate::error::Result;
use crate::fulltext::rank::Rankings;
use crate::spill::WorkAreas;
use crate::value::DataType;

/// \[DESIGN\] Where an instance of a temporary table keeps its entries: the
/// pool and file of its pages, a scratch file removed once the instance
/// is emptied or gone; the database's work areas, where a build sorts what
/// memory does not hold; and the rankings a full-text index may name
/// (RULES.md D87).
pub struct InstancePages {
    /// The pool of the instance's pages.
    pub pool: Arc<BufferPool>,
    /// The instance's file in `pool`.
    pub file: FileId,
    /// The database's work areas.
    pub work: Arc<WorkAreas>,
    /// The database's rankings.
    pub rankings: Rankings,
}

/// \[DESIGN\] An index method as it makes the entries of a temporary
/// table's instance (RULES.md D49, R-SAFE-3).
///
/// Contract:
/// * `create_in` keeps the `Index` contract, as `IndexMethod::create_on`
///   does, and keeps the index's pages in `pages` alone.
/// * The instance may let an index go without `Index::discard`, as its
///   file is removed with it, and asks nothing of it after.
/// * It is called with no lock of the database held, and calls nothing of
///   the database (R-ERR-4).
pub trait TemporaryIndexes: Send + Sync {
    /// A new, empty index of key types `columns` for the index `on`
    /// describes, of the temporary table it describes, kept in `pages`.
    ///
    /// # Errors
    ///
    /// As `IndexMethod::create_on`; the statement that needed it fails.
    fn create_in(&self, pages: &InstancePages, columns: &[DataType], on: (&TableDesc, &IndexDesc)) -> Result<Box<dyn Index>>;

    /// The projection an index `create_in` makes of these would declare
    /// (`Index::key_projection`), known before one is made, as a prepared
    /// reader of the instance sees one contract whether its entries are
    /// made yet or not (RULES.md D85). Default none, of a method whose
    /// indexes keep their keys.
    fn key_projection_of(&self, _columns: &[DataType], _on: (&TableDesc, &IndexDesc)) -> Option<Arc<dyn KeyProjection>> {
        None
    }
}

/// The projection of an index that keeps its keys, none.
fn kept(_: &[DataType], _: &IndexDesc) -> Option<Arc<dyn KeyProjection>> {
    None
}

/// The projection of a geometry index of one SRID (`RTreeMethod::projection`).
fn spatial(columns: &[DataType], _: &IndexDesc) -> Option<Arc<dyn KeyProjection>> {
    RTreeMethod::projection(columns)
}

/// The projection of a JSON index (`JsonMethod::projection`).
fn documents(_: &[DataType], _: &IndexDesc) -> Option<Arc<dyn KeyProjection>> {
    Some(JsonMethod::projection())
}

/// The projection of a dense vector index, every key to one.
fn vectors(_: &[DataType], _: &IndexDesc) -> Option<Arc<dyn KeyProjection>> {
    Some(super::vector::projection())
}

/// Each built-in method that keeps its indexes in a pager file serves a
/// temporary table as a method of its kind made in the instance's file,
/// its memory the instance's pool alone, and a vector method's metrics
/// and quantizers the built-in ones; each with the projection its indexes
/// declare.
macro_rules! in_pages {
    ($($method:ty => $projection:ident),+ $(,)?) => {$(
        impl TemporaryIndexes for $method {
            fn create_in(&self, pages: &InstancePages, columns: &[DataType], on: (&TableDesc, &IndexDesc)) -> Result<Box<dyn Index>> {
                <$method>::new(Arc::clone(&pages.pool), pages.file).create_on(columns, on)
            }
            fn key_projection_of(&self, columns: &[DataType], on: (&TableDesc, &IndexDesc)) -> Option<Arc<dyn KeyProjection>> {
                $projection(columns, on.1)
            }
        }
    )+};
}

in_pages!(
    BTreeMethod => kept,
    HashMethod => kept,
    RTreeMethod => spatial,
    JsonMethod => documents,
    AdjacencyMethod => kept,
    LabelsMethod => kept,
    ReachabilityMethod => kept,
    DiskAnnMethod => vectors,
    HnswMethod => vectors,
    IvfMethod => vectors,
);

/// Its documents' places sorted in the database's work areas (RULES.md
/// D38, D86), its rankings the database's.
impl TemporaryIndexes for FullTextMethod {
    fn create_in(&self, pages: &InstancePages, columns: &[DataType], on: (&TableDesc, &IndexDesc)) -> Result<Box<dyn Index>> {
        let method = FullTextMethod::with_work(Arc::clone(&pages.pool), pages.file, Arc::clone(&pages.work))
            .with_rankings(Arc::clone(&pages.rankings));
        method.create_on(columns, on)
    }
    /// Of the descriptor's options (RULES.md D86); none of one it refuses,
    /// which makes no index either.
    fn key_projection_of(&self, _: &[DataType], (_, index): (&TableDesc, &IndexDesc)) -> Option<Arc<dyn KeyProjection>> {
        FullTextMethod::projection(index).ok()
    }
}
