//! \[EXTENSION\] RULES.md D3038 The Definition Schema's base table
//! FUTURE_PRIVILEGES. It has one row of each privilege granted on a
//! schema's future objects (`catalog/future.rs`), in the order granted,
//! which INFORMATION_SCHEMA.FUTURE_PRIVILEGES reads
//! (`system/information/future.rs`). Its form is USAGE_PRIVILEGES's
//! [ISO/IEC 9075:1992 §21.3.22], with no object's name, since the objects
//! are those still to come, and with the privilege's name.

use std::sync::Arc;

use super::{Columns, defined};
use crate::ast::SchemaObjects;
use crate::catalog::ColumnDesc;
use crate::storage::Row;
use crate::system::{PUBLIC, Rows, Seen, SystemTable, catalog_name, text, yes};

/// The tables.
pub(super) fn tables() -> Vec<Arc<dyn SystemTable>> {
    vec![defined("FUTURE_PRIVILEGES", future_privileges_columns, Rows::Infallible(future_privileges))]
}

/// Its columns, each NOT NULL.
fn future_privileges_columns() -> Vec<ColumnDesc> {
    let columns = Columns::of().id("GRANTOR", true).id("GRANTEE", true).id("OBJECT_CATALOG", true).id("OBJECT_SCHEMA", true);
    columns.data("OBJECT_TYPE", true).data("PRIVILEGE_TYPE", true).data("IS_GRANTABLE", true).done()
}

/// The OBJECT_TYPE of a privilege on future objects of `kind`, the word
/// USAGE_PRIVILEGES gives one of them.
const fn object_type(kind: SchemaObjects) -> &'static str {
    match kind {
        SchemaObjects::Tables => "TABLE",
        SchemaObjects::Views => "VIEW",
        SchemaObjects::Sequences => "SEQUENCE",
    }
}

/// Each privilege on future objects. A row gives the grantor, the grantee,
/// PUBLIC for a privilege granted to all, the schema, the kind of object,
/// the privilege, and whether it is grantable.
fn future_privileges(seen: &Seen<'_>) -> Vec<Row> {
    let catalog = catalog_name(seen);
    let row = |g: &crate::catalog::FutureGrant| {
        let grantee = text(g.grantee.as_deref().unwrap_or(PUBLIC));
        let kind = [text(object_type(g.kind)), text(g.action.name()), yes(g.grantable)];
        [vec![text(&g.grantor), grantee, catalog.clone(), text(&g.schema)], kind.to_vec()].concat()
    };
    seen.state.catalog.future_grants().iter().map(row).collect()
}
