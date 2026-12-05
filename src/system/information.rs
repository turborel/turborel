//! [ISO/IEC 9075:1992 §21.2] The Information Schema. Its views are each
//! defined as the standard defines it, over the Definition Schema
//! (`system/definition.rs`). Each is bound as owned by INFORMATION_SCHEMA
//! wherever a statement names one. Its base table is
//! INFORMATION_SCHEMA_CATALOG_NAME [§21.2.2]. The text is the standard's
//! except where it is not SQL, and each correction is noted. Its assertion
//! [§21.2.3] holds of the table, which has one row. Its domains
//! [§21.2.27-§21.2.29] are not defined as domains, and its columns are of
//! their types instead (`system.rs`).
//!
//! A view of ISO/IEC 9075:1992 may choose what to show by CURRENT_USER, as
//! a privilege's grantee or grantor or a schema's owner. There each enabled
//! role chooses too, read from ENABLED_ROLES (`information/roles.rs`), as
//! the views of ISO/IEC 9075-11:2006 draft Clause 5 read it. That is
//! because what a role a session has set brings it is shown as its
//! privileges are current [ISO/IEC 9075-2:2023 §4.42.4]. So
//! TABLE_PRIVILEGES, COLUMN_PRIVILEGES and USAGE_PRIVILEGES put their
//! grantee or grantor test in parentheses, as the draft does [§5.19, §5.60,
//! §5.71], before AND tests the catalog. The owner of a schema is tested by
//! CURRENT_USER where COLUMNS wrote USER, which is the same [ISO/IEC
//! 9075:1992 §6.2 SR3].
//!
//! \[EXTENSION\] RULES.md D3585 Each view that lists an object a remark
//! may be on ends with the column REMARKS, the remark COMMENT ON set on
//! the row's object, read from DEFINITION_SCHEMA.REMARKS, or null.

mod composites;
mod conformance;
mod constraints;
mod extensions;
mod future;
mod graph_types;
mod graphs;
mod modules;
mod native;
mod objects;
mod roles;
mod short_names;
mod structured;
mod triggers;
mod usage;
mod user_types;
mod xml_schemas;

use std::sync::OnceLock;

use super::{Seen, SystemTable, catalog_name, identifier};
use crate::catalog::{ColumnDesc, CommentKey, CommentKind, QualifiedName};
use crate::error::Result;
use crate::hash::xxhash::Xxh3Map;
use crate::storage::Row;

/// [ISO/IEC 9075:1992 §21.2.2] INFORMATION_SCHEMA_CATALOG_NAME. Its one
/// row is the name of the catalog in which the Information Schema resides,
/// and \[EXTENSION\] the remark COMMENT ON DATABASE set (RULES.md D3585).
pub(super) struct CatalogName;

impl SystemTable for CatalogName {
    fn name(&self) -> &'static str {
        "INFORMATION_SCHEMA_CATALOG_NAME"
    }
    fn columns(&self) -> Vec<ColumnDesc> {
        vec![identifier("CATALOG_NAME", true), super::remarks_column()]
    }
    fn rows(&self, seen: &Seen<'_>) -> Result<Vec<Row>> {
        let database = CommentKey::of(CommentKind::Database, QualifiedName { auth: String::new(), ident: String::new() });
        Ok(vec![vec![catalog_name(seen), super::remark(seen, &database)]])
    }
}

/// A view of the Information Schema, with its name and its `<query
/// expression>`, which reads the Definition Schema.
#[derive(Debug, Clone, Copy)]
pub struct SystemView {
    /// Its name, in INFORMATION_SCHEMA.
    pub name: &'static str,
    /// Its `<query expression>`.
    pub query: &'static str,
}

/// The view `name` of the Information Schema, or of SQL/MM Spatial's.
pub fn view(name: &QualifiedName) -> Option<&'static SystemView> {
    by_name().get(name).copied()
}

/// \[DESIGN\] The views by their names, each named once. Every table a
/// statement names is looked for among them, so the lookup is one probe,
/// not a walk of them all.
fn by_name() -> &'static Xxh3Map<QualifiedName, &'static SystemView> {
    static ALL: OnceLock<Xxh3Map<QualifiedName, &'static SystemView>> = OnceLock::new();
    ALL.get_or_init(|| {
        let mut all = Xxh3Map::default();
        for v in views() {
            // The first of a name is the one found, as a walk finds it.
            all.entry(super::spatial::name_of(v)).or_insert(v);
        }
        all
    })
}

/// The views of the Information Schema, in order. First come those of
/// ISO/IEC 9075:1992 (`objects.rs`, `constraints.rs`). Then come those of
/// arrays and row types (`composites.rs`), user-defined types, structured
/// types, roles, triggers, SQL-server modules, usage (`usage.rs`), what
/// this implementation supports (`conformance.rs`) and registered XML
/// Schemas. Then come the short name views (`short_names.rs`). Last come
/// those of property graphs (`graphs.rs`), node and edge tables
/// (`native.rs`), graph types (`graph_types.rs`), extensions
/// (`extensions.rs`), the privileges on schemas' future objects
/// (`future.rs`), SQL/MM Spatial and Simple feature access
/// (`spatial/sfa.rs`).
pub(crate) fn views() -> &'static [SystemView] {
    static ALL: OnceLock<Vec<SystemView>> = OnceLock::new();
    let parts = [
        composites::VIEWS,
        user_types::VIEWS,
        structured::VIEWS,
        roles::VIEWS,
        triggers::VIEWS,
        modules::VIEWS,
        usage::VIEWS,
        conformance::VIEWS,
    ];
    let short = short_names::PARTS.as_slice();
    let standard = [objects::VIEWS, constraints::VIEWS];
    let ours = [
        graphs::VIEWS,
        native::VIEWS,
        graph_types::VIEWS,
        extensions::VIEWS,
        future::VIEWS,
        super::spatial::SPATIAL_VIEWS,
        super::spatial::SF_VIEWS,
    ];
    ALL.get_or_init(|| [standard.as_slice(), parts.as_slice(), &[xml_schemas::VIEWS], short, ours.as_slice()].concat().concat())
}
