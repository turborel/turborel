//! The contract of an index a method makes of a temporary table's
//! instance (`TemporaryIndexes::create_in`, RULES.md D49): the same as of
//! one it makes of a base table, its entries in the instance's pages.

use std::sync::Arc;

use turborel::catalog::{ColumnDesc, IndexDesc, QualifiedName, TableDesc};
use turborel::disk::buffer::{BufferPool, FileId};
use turborel::fulltext::rank;
use turborel::index::{Index, IndexMethod, InstancePages};
use turborel::memory::MemoryBudget;
use turborel::spill::WorkAreas;
use turborel::value::DataType;

/// The bytes the instance's work areas may hold, more than the contract's
/// few entries need.
const WORK_BYTES: usize = 1 << 26;

/// The schema and name of the temporary table the indexes are of.
const TABLE: (&str, &str) = ("S", "G");

/// A temporary table of a NOT NULL column of each of `types`, C0 on, and
/// an index of `method` on them all, of no options and no collation, as
/// CREATE INDEX of no WITH clause describes it.
fn described(method: &str, types: &[DataType]) -> (TableDesc, IndexDesc) {
    let name = QualifiedName { auth: TABLE.0.into(), ident: TABLE.1.into() };
    let column = |(at, t): (usize, &DataType)| ColumnDesc {
        name: format!("C{at}"),
        data_type: t.clone(),
        not_null: true,
        default: None,
        domain: None,
        collation: None,
        generated: None,
    };
    let table = TableDesc {
        periods: Vec::new(),
        typed: None,
        name: name.clone(),
        columns: types.iter().enumerate().map(column).collect(),
        constraints: Vec::new(),
        engine: String::new(),
        options: Vec::new(),
        generation: 0,
        temporary: None,
        span: 0,
    };
    let index = IndexDesc {
        name: format!("{}_{method}", TABLE.1),
        table: name,
        columns: (0..types.len()).collect(),
        method: method.to_owned(),
        unique: false,
        options: Vec::new(),
        collations: Vec::new(),
        nulls: false,
        expressions: Vec::new(),
    };
    (table, index)
}

/// The pages of an instance, in `file` of `pool`, with work areas of their
/// own and the built-in rankings, as a database gives them.
pub fn instance(pool: &Arc<BufferPool>, file: FileId) -> InstancePages {
    let work = Arc::new(WorkAreas::new(MemoryBudget::new(WORK_BYTES)));
    InstancePages { pool: Arc::clone(pool), file, work, rankings: rank::built_in() }
}

/// A new index of `method`'s of key types `types` in `pages`, as a
/// temporary table's instance makes it, if the method serves one.
pub fn made_in(method: &dyn IndexMethod, types: &[DataType], pages: &InstancePages) -> Option<Arc<dyn Index>> {
    let temporary = method.temporary_indexes()?;
    let (table, index) = described(method.name(), types);
    Some(Arc::from(temporary.create_in(pages, types, (&table, &index)).unwrap()))
}
