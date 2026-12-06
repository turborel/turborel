//! \[EXTENSION\] The indexes of a script (RULES.md D4176). Each index a
//! CREATE INDEX made is written as the CREATE INDEX of its method that
//! makes it again, its key parts, columns or expressions as written, and
//! the options it sets in WITH. An index of a graph's adjacency, labels or
//! reachability, which CREATE ADJACENCY, LABEL or REACHABILITY INDEX made,
//! is the CREATE INDEX of its method those statements run, so it is
//! written as one too. An index of a partitioned table is its template,
//! made again on each partition.
//!
//! An index is made after the rows are loaded, so it is built once of
//! them, by the owner of its table's schema, who alone makes one. An
//! index another statement made is left to it. That is a UNIQUE or
//! PRIMARY KEY constraint's, a template's on a partition, a global
//! index's, the index of the chunks' embeddings a hybrid index that
//! embeds its text keeps beside it, and the adjacency index CREATE GRAPH
//! made of each edge table of a GQL graph.

use std::collections::HashSet;

use super::{Cx, Item, Phase, Script, Space, global, ident, qualified};
use crate::catalog::{DERIVED_SEPARATOR, EXPRESSION_PART, IndexDesc, QualifiedName, TableDesc};
use crate::db::graphs::native::is_pseudo_index;
use crate::db::model_named;
use crate::error::Result;
use crate::index::vector::hybrid::{CHUNKS_SUFFIX, MODEL_OPTION, STATE_OPTION, VECTORS_SUFFIX, embeds};
use crate::value::Value;

/// The kind of an index's statement.
const INDEX: &str = "INDEX";
/// The last part of the name of an adjacency index an ENFORCED graph makes
/// of an edge table, after the graph's name and the table's alias
/// (`db/graphs/adjacency.rs`).
const ADJACENCY: &str = "ADJACENCY";

/// The key parts of an index of a table of columns `names`, its columns
/// at `columns`, `EXPRESSION_PART` where an expression of `expressions`
/// is, each written as CREATE INDEX writes it.
fn key_parts(names: &[&str], columns: &[usize], expressions: &[(usize, &str)]) -> Vec<String> {
    let part = |(at, column): (usize, &usize)| {
        if *column == EXPRESSION_PART {
            expressions.iter().find(|(part, _)| *part == at).map(|(_, text)| format!("({text})"))
        } else {
            names.get(*column).map(|name| ident(name))
        }
    };
    columns.iter().enumerate().filter_map(part).collect()
}

/// The CREATE INDEX of index `name` on `table`, of key parts `parts`, by
/// `method`, of options `options`. HYBRID.STATE is left out, as the index
/// sets it itself and refuses it written.
fn create_index(name: &str, table: &QualifiedName, parts: &[String], (method, options): (&str, &[(String, Value)])) -> String {
    let method = ident(&method.to_ascii_uppercase());
    let mut sql = format!("CREATE INDEX {} ON {} ({}) USING {method}", ident(name), qualified(table), parts.join(", "));
    let set: Vec<String> = options.iter().filter(|(n, _)| n != STATE_OPTION).map(|(n, v)| format!("{n} = {}", v.to_literal())).collect();
    if !set.is_empty() {
        sql.push_str(" WITH (");
        sql.push_str(&set.join(", "));
        sql.push(')');
    }
    sql
}

/// The hybrid indexes that embed their text, each its name and its
/// table's schema, which keep beside them a table of chunks, the index of
/// their embeddings and the pipeline that fills it.
pub(super) fn embedding(cx: &Cx<'_>) -> Vec<(String, String)> {
    let tables = cx.st.catalog.tables();
    let each = tables.iter().flat_map(|t| cx.st.catalog.indexes(&t.name).into_iter().map(move |ix| (t, ix)));
    each.filter(|(_, ix)| embeds(&ix.method, &ix.options)).map(|(t, ix)| (ix.name.clone(), t.name.auth.clone())).collect()
}

/// The names of the indexes of the chunks' embeddings the hybrid indexes
/// that embed their text keep beside them, and the tables of chunks each
/// keeps, with the hybrid index's name.
fn kept_beside(cx: &Cx<'_>) -> (HashSet<String>, Vec<(QualifiedName, String)>) {
    let hybrids = embedding(cx);
    let vectors = hybrids.iter().map(|(name, _)| format!("{name}{VECTORS_SUFFIX}")).collect();
    let chunks =
        hybrids.into_iter().map(|(name, schema)| (QualifiedName { auth: schema, ident: format!("{name}{CHUNKS_SUFFIX}") }, name)).collect();
    (vectors, chunks)
}

/// The names of the adjacency indexes CREATE GRAPH made of the edge
/// tables of the GQL graphs, as an ENFORCED graph makes one of each edge
/// table it is made with [GS §13.2].
fn made_by_graphs(cx: &Cx<'_>) -> HashSet<String> {
    let gql = cx.st.catalog.gql().gql_graphs();
    let graphs = gql.iter().filter_map(|g| cx.st.catalog.graph(&g.name));
    graphs.flat_map(|g| g.edges().map(|e| format!("{}_{}_{ADJACENCY}", g.name.ident, e.alias))).collect()
}

/// Whether the index `ix` is one another statement made. It is a
/// constraint's, or one a template made on a partition, or a global
/// index, whose names hold a NUL no CREATE INDEX writes.
fn made_by_another(ix: &IndexDesc) -> bool {
    ix.unique || ix.name.contains(DERIVED_SEPARATOR)
}

/// The model a hybrid index of options `options` embeds its text by, its
/// name qualified by `schema` where written without one.
fn model_of(options: &[(String, Value)], schema: &str) -> Option<QualifiedName> {
    let Some((_, Value::Char(text))) = options.iter().find(|(n, _)| n == MODEL_OPTION) else { return None };
    let name = model_named(text)?;
    Some(QualifiedName { auth: name.auth.unwrap_or_else(|| schema.to_owned()), ident: name.ident })
}

/// The item of the index `name` of `table`, of key parts `parts`, by
/// `method` of `options`.
fn item(cx: &Cx<'_>, (name, table): (&str, &TableDesc), parts: &[String], (method, options): (&str, &[(String, Value)])) -> Item {
    let schema = &table.name.auth;
    let shown = QualifiedName { auth: schema.clone(), ident: name.to_owned() };
    let made = Item::new(Phase::After, INDEX, create_index(name, &table.name, parts, (method, options)))
        .defining(Space::Index, &global(name))
        .of(&shown)
        .needing(Space::Relation, &table.name)
        .acted_by(cx.acting(schema))
        // An index statement runs outside a transaction (RULES.md D34).
        .outside();
    let model = if embeds(method, options) { model_of(options, schema) } else { None };
    match model {
        Some(model) => made.needing(Space::Model, &model),
        None => made,
    }
}

/// Adds the statements of the indexes of the schemas scripted to `script`.
///
/// # Errors
///
/// None. Every index is read from the catalog.
pub(super) fn add(cx: &Cx<'_>, script: &mut Script) -> Result<()> {
    let (mut implicit, chunks) = kept_beside(cx);
    implicit.extend(made_by_graphs(cx));
    for table in cx.st.catalog.tables() {
        if !cx.holds(&table.name.auth) {
            continue;
        }
        let names: Vec<&str> = table.columns.iter().map(|c| c.name.as_str()).collect();
        // An index of a table of chunks is made after the hybrid index that makes the table.
        let beside = chunks.iter().find(|(of, _)| *of == table.name).map(|(_, hybrid)| global(hybrid));
        for ix in cx.st.catalog.indexes(&table.name) {
            // A node's or edge's pseudo-indexes are made by AS NODE or AS EDGE.
            if made_by_another(ix) || implicit.contains(&ix.name) || is_pseudo_index(table, &ix.name) {
                continue;
            }
            let expressions: Vec<(usize, &str)> = ix.expressions.iter().map(|e| (e.part, e.text.as_str())).collect();
            let parts = key_parts(&names, &ix.columns, &expressions);
            let made = item(cx, (&ix.name, table), &parts, (&ix.method, &ix.options));
            script.push(match &beside {
                Some(hybrid) => made.needing(Space::Index, hybrid),
                None => made,
            });
        }
        templates(cx, (table, &names), script);
    }
    Ok(())
}

/// Adds the statements of the index templates of `table`, of columns
/// `names`, if it is partitioned, each the CREATE INDEX of the
/// partitioned table that makes it (RULES.md D158). A UNIQUE constraint's
/// is its constraint's.
fn templates(cx: &Cx<'_>, (table, names): (&TableDesc, &[&str]), script: &mut Script) {
    let Some(key) = cx.st.catalog.partitioning().key(&table.name) else { return };
    for t in key.templates.iter().filter(|t| !t.unique) {
        let expressions: Vec<(usize, &str)> = t.expressions.iter().map(|(part, text)| (*part, text.as_str())).collect();
        let parts = key_parts(names, &t.columns, &expressions);
        script.push(item(cx, (&t.name, table), &parts, (&t.method, &t.options)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [EXTENSION] RULES.md D4176. An index is written as the
    /// CREATE INDEX of its method, its columns and expressions in the
    /// places of its key, and its options in WITH but HYBRID.STATE.
    #[test]
    fn an_index_is_written_as_its_create_index() {
        let parts = key_parts(&["A", "b c"], &[1, EXPRESSION_PART, 0], &[(1, "\"A\" AND TRUE")]);
        assert_eq!(parts, ["\"b c\"", "(\"A\" AND TRUE)", "A"]);
        let table = QualifiedName { auth: "S".to_owned(), ident: "T".to_owned() };
        let options = vec![("JSON.MAX_DEPTH".to_owned(), Value::Char("x".into())), (STATE_OPTION.to_owned(), Value::Char("READY".into()))];
        let sql = create_index("I", &table, &parts, ("json", &options));
        let using = |m: &str| format!("USING {}", ident(m));
        assert_eq!(sql, format!("CREATE INDEX I ON S.T (\"b c\", (\"A\" AND TRUE), A) {} WITH (JSON.MAX_DEPTH = 'x')", using("JSON")));
        let plain = create_index("I", &table, &["A".to_owned()], ("btree", &[]));
        assert_eq!(plain, format!("CREATE INDEX I ON S.T (A) {}", using("BTREE")));
    }
}
