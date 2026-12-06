//! \[EXTENSION\] The remarks of a script (RULES.md D3580, D4179). Each is
//! set by COMMENT ON its object, after the rows, as the identifier that
//! may set it runs it (RULES.md D3584). That is the owner of the schema of
//! an object of a schema, a column, a constraint or an index's table, the
//! identifier that made a role, and the database's owner of a user, an
//! extension and the database. A remark on an object of a schema not
//! scripted is left out, and one of no schema is written only when the
//! database is written whole.

use super::super::database::role_acting;
use super::super::{Acting, Cx, Item, Phase, Script, Space, ident, literal, qualified};
use crate::catalog::{CommentKey, CommentKind};
use crate::error::{Code, Result, SqlError};
use crate::settings::CATALOG_NAME;

/// \[EXTENSION\] The kind of a row that sets a remark.
const COMMENT: &str = "COMMENT";

/// Adds COMMENT ON of each remark of what is scripted.
///
/// # Errors
///
/// As `commented`.
pub(super) fn add(cx: &Cx<'_>, script: &mut Script) -> Result<()> {
    for (key, text) in cx.st.catalog.comments().iter() {
        let Some((object, acting)) = commented(cx, key)? else { continue };
        let sql = format!("COMMENT ON {object} IS {}", literal(text));
        let mut item = Item::new(Phase::After, COMMENT, sql).of(&key.name).acted_by(acting);
        if key.kind == CommentKind::Index {
            item = item.needing(Space::Index, &key.name);
        }
        script.push(item);
    }
    Ok(())
}

/// The `<commented object>` of `key`, and whom its remark is set as, or
/// none if it is not scripted.
///
/// # Errors
///
/// SQLCODE -916 of a remark on an index that is not there, which every
/// change that drops one takes away (RULES.md D3580); and as
/// `role_acting`.
fn commented(cx: &Cx<'_>, key: &CommentKey) -> Result<Option<(String, Acting)>> {
    let name = &key.name;
    let in_schema = |what: String| cx.holds(&name.auth).then(|| (what, cx.acting(&name.auth)));
    let whole = |what: String, acting: Acting| cx.whole().then_some((what, acting));
    let q = qualified(name);
    Ok(match key.kind {
        CommentKind::Schema => in_schema(format!("SCHEMA {}", ident(&name.auth))),
        CommentKind::Table => in_schema(format!("TABLE {q}")),
        CommentKind::Column => in_schema(format!("COLUMN {q}.{}", ident(&key.part))),
        CommentKind::TableConstraint => in_schema(format!("CONSTRAINT {} ON {q}", ident(&key.part))),
        CommentKind::DomainConstraint => in_schema(format!("CONSTRAINT {} ON DOMAIN {q}", ident(&key.part))),
        CommentKind::Assertion => in_schema(format!("ASSERTION {q}")),
        CommentKind::Domain => in_schema(format!("DOMAIN {q}")),
        CommentKind::Collation => in_schema(format!("COLLATION {q}")),
        CommentKind::Sequence => in_schema(format!("SEQUENCE {q}")),
        CommentKind::Type => in_schema(format!("TYPE {q}")),
        CommentKind::Routine => in_schema(format!("SPECIFIC ROUTINE {q}")),
        CommentKind::Trigger => in_schema(format!("TRIGGER {q}")),
        CommentKind::Module => in_schema(format!("MODULE {q}")),
        CommentKind::PropertyGraph => in_schema(format!("PROPERTY GRAPH {q}")),
        CommentKind::GraphType => in_schema(format!("GRAPH TYPE {q}")),
        CommentKind::GqlGraph => in_schema(format!("GRAPH {q}")),
        CommentKind::Model => in_schema(format!("MODEL {q}")),
        CommentKind::Pipeline => in_schema(format!("VECTOR PIPELINE {q}")),
        CommentKind::XmlSchema => in_schema(format!("XML SCHEMA {q}")),
        CommentKind::XQueryModule => in_schema(format!("XQUERY MODULE {q}")),
        CommentKind::Index => {
            let Some(ix) = cx.st.catalog.index(&name.ident) else {
                let msg = format!("[DESIGN] the remark on the index {} names no index", name.ident);
                return Err(SqlError::new(Code::Corrupt, msg));
            };
            let schema = &ix.table.auth;
            cx.holds(schema).then(|| (format!("INDEX {}", ident(&name.ident)), cx.acting(schema)))
        }
        CommentKind::Extension => whole(format!("EXTENSION {}", ident(&name.ident)), Acting::Owner),
        CommentKind::Role => whole(format!("ROLE {}", ident(&name.ident)), role_acting(cx, &name.ident)?),
        CommentKind::User => whole(format!("USER {}", ident(&name.ident)), Acting::Owner),
        CommentKind::Database => {
            let catalog = cx.st.settings.get(CATALOG_NAME).to_string();
            whole(format!("DATABASE {}", ident(catalog.trim_end())), Acting::Owner)
        }
    })
}
