//! \[EXTENSION\] RULES.md D3585 The Definition Schema's base table REMARKS.
//! It has one row of each remark COMMENT ON set (`catalog/comments.rs`),
//! in the order of its object, which the views of the Information Schema
//! read for their REMARKS columns (`system/information.rs`). OBJECT_TYPE
//! names the kind of object as USAGE_PRIVILEGES and the views name it.
//! OBJECT_SCHEMA is the object's schema and OBJECT_NAME its name, each
//! null where the object is in no schema or has no name. PART_NAME is the
//! name of the column or constraint the remark is on, null for a remark on
//! the object itself.

use std::sync::Arc;

use super::{Columns, defined};
use crate::catalog::{ColumnDesc, CommentKey, CommentKind};
use crate::storage::Row;
use crate::system::{Rows, Seen, SystemTable, catalog_name, text};
use crate::value::Value;

/// The tables.
pub(super) fn tables() -> Vec<Arc<dyn SystemTable>> {
    vec![defined("REMARKS", remarks_columns, Rows::Infallible(remarks))]
}

/// Its columns, each NOT NULL but OBJECT_SCHEMA, OBJECT_NAME and
/// PART_NAME.
fn remarks_columns() -> Vec<ColumnDesc> {
    let columns = Columns::of().id("OBJECT_CATALOG", true).id("OBJECT_SCHEMA", false).id("OBJECT_NAME", false);
    columns.data("OBJECT_TYPE", true).id("PART_NAME", false).data("REMARKS", true).done()
}

/// `s` as a value, null where it is empty.
fn named(s: &str) -> Value {
    if s.is_empty() { Value::Null } else { text(s) }
}

/// The OBJECT_SCHEMA and OBJECT_NAME of the remark kept under `k`. A
/// schema's name is its OBJECT_SCHEMA, with no OBJECT_NAME.
fn names_of(k: &CommentKey) -> (Value, Value) {
    let name = if k.kind == CommentKind::Schema { Value::Null } else { named(&k.name.ident) };
    (named(&k.name.auth), name)
}

/// Each remark. A row gives the catalog, the object's schema and name, its
/// kind, the part of it, and the remark.
fn remarks(seen: &Seen<'_>) -> Vec<Row> {
    let catalog = catalog_name(seen);
    let row = |(k, remark): (&CommentKey, &str)| {
        let (schema, name) = names_of(k);
        vec![catalog.clone(), schema, name, text(k.kind.object_type()), named(&k.part), text(remark)]
    };
    seen.state.catalog.comments().iter().map(row).collect()
}
