//! \[EXTENSION\] The spatial definitions of a script and its remarks
//! (RULES.md D4180). The spatial reference systems the database defines,
//! beyond those it supplies, and its linear referencing methods are made
//! by the procedures that defined them [ISO/IEC 13249-3:2016 (DIS, SC32
//! N2593) §20.3, §21.2.3], ST_DEFINESRS and ST_DEFINELRM, before any table
//! whose column may name one. The columns registered with a system or a
//! method are registered again by ST_REGISTERGEOMETRYCOLUMN and
//! ST_REGISTERLRCOLUMN, run as the owner of the table's schema, once the
//! table is made. The remarks are set by COMMENT ON (`extended/comments.rs`).

mod comments;

use super::{Cx, Item, Phase, Script, Space, global, literal};
use crate::catalog::QualifiedName;
use crate::error::Result;

/// \[EXTENSION\] The kind of a row that defines a spatial reference system.
const SYSTEM: &str = "SPATIAL REFERENCE SYSTEM";
/// \[EXTENSION\] The kind of a row that defines a linear referencing
/// method.
const METHOD: &str = "LINEAR REFERENCING METHOD";
/// \[EXTENSION\] The kind of a row that registers a column.
const REGISTRATION: &str = "COLUMN REGISTRATION";

/// Adds the registrations of the columns of the schemas scripted, and
/// the remarks, to `script`.
///
/// # Errors
///
/// As `comments::add`, of a remark whose object or role cannot be found.
pub(super) fn add(cx: &Cx<'_>, script: &mut Script) -> Result<()> {
    registrations(cx, script);
    comments::add(cx, script)
}

/// A null of character type, as a procedure's argument types it.
const NO_TEXT: &str = "CAST(NULL AS VARCHAR(1))";
/// A null of integer type.
const NO_NUMBER: &str = "CAST(NULL AS INTEGER)";

/// `text` as a literal, or a null of none.
fn or_null(text: Option<&str>) -> String {
    text.map_or_else(|| NO_TEXT.to_owned(), literal)
}

/// An organization and its identifier as two arguments, or two nulls.
fn organization(of: Option<&(String, i32)>) -> String {
    of.map_or_else(|| format!("{NO_TEXT}, {NO_NUMBER}"), |(org, id)| format!("{}, {id}", literal(org)))
}

/// The name of the spatial reference system of identifier `id`.
fn system_name(id: i32) -> QualifiedName {
    global(&id.to_string())
}

/// The name of the linear referencing method of identifier `id`.
fn method_name(id: i32) -> QualifiedName {
    global(&format!("LRM {id}"))
}

/// Adds the definition of each spatial reference system and linear
/// referencing method the database defines. They are the database's and
/// of no schema, so they are written only when it is written whole, by
/// `database.rs`.
pub(super) fn systems(cx: &Cx<'_>, script: &mut Script) {
    let spatial = cx.st.catalog.spatial();
    for s in spatial.systems() {
        let sql = format!(
            "CALL ST_DEFINESRS({}, {}, {}, {}, {})",
            literal(&s.name),
            s.id,
            organization(s.organization.as_ref()),
            literal(&s.definition),
            or_null(s.description.as_deref())
        );
        script.push(Item::new(Phase::Before, SYSTEM, sql).defining(Space::Spatial, &system_name(s.id)).of(&global(&s.name)));
    }
    for m in spatial.lrms() {
        let sql = format!(
            "CALL ST_DEFINELRM({}, {}, {}, {}, {})",
            literal(&m.name),
            m.id,
            organization(m.organization.as_ref()),
            literal(&m.definition),
            or_null(m.description.as_deref())
        );
        script.push(Item::new(Phase::Before, METHOD, sql).defining(Space::Other, &method_name(m.id)).of(&global(&m.name)));
    }
}

/// Adds the registration of each column of a table of a schema scripted
/// with a spatial reference system or a linear referencing method.
fn registrations(cx: &Cx<'_>, script: &mut Script) {
    let spatial = cx.st.catalog.spatial();
    for c in spatial.columns().iter().filter(|c| cx.holds(&c.table.auth)) {
        let id = c.srs.as_deref().and_then(|name| spatial.system_id(name));
        let args = format!("{}, {}", column_arguments(&c.table, &c.column), or_null(c.srs.as_deref()));
        let item = registration(cx, &c.table, format!("CALL ST_REGISTERGEOMETRYCOLUMN({args})"));
        script.push(item.needing_all(id.map(|i| (Space::Spatial, system_name(i)))));
    }
    for c in spatial.lr_columns().iter().filter(|c| cx.holds(&c.table.auth)) {
        let method = c.lrm.map_or_else(|| NO_NUMBER.to_owned(), |id| id.to_string());
        let args = format!("{}, {method}", column_arguments(&c.table, &c.column));
        let item = registration(cx, &c.table, format!("CALL ST_REGISTERLRCOLUMN({args})"));
        script.push(item.needing_all(c.lrm.map(|i| (Space::Other, method_name(i)))));
    }
}

/// The schema, table and column arguments of a registration of `column`
/// of `table`.
fn column_arguments(table: &QualifiedName, column: &str) -> String {
    format!("{}, {}, {}", literal(&table.auth), literal(&table.ident), literal(column))
}

/// The registration `sql` of a column of `table`, run as its schema's
/// owner once the table is made.
fn registration(cx: &Cx<'_>, table: &QualifiedName, sql: String) -> Item {
    let item = Item::new(Phase::Before, REGISTRATION, sql).of(table).needing(Space::Relation, table);
    item.acted_by(cx.acting(&table.auth))
}
