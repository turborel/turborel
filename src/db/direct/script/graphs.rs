//! \[EXTENSION\] The graphs of a script (RULES.md D4177). A graph type is
//! written as the CREATE GRAPH TYPE the catalog keeps of it, its name
//! qualified. A GQL graph is written as CREATE GRAPH, which makes its
//! tables, their sequence and its property graph again, and its tables'
//! rows are loaded as any table's, its vertices' before its edges'. Its
//! sequence goes on from where it was, by ALTER SEQUENCE RESTART WITH. A
//! property graph that is no GQL graph's is written as the CREATE
//! PROPERTY GRAPH of its element tables, each with its alias, key, ends,
//! labels and properties, and its mode. It is made after the rows and the
//! foreign keys of an ENFORCED graph, and after the adjacency indexes of
//! its edge tables, so it makes none of its own beside them. A schema's
//! SYS_GRAPH, the graph the database keeps of its node and edge tables,
//! is made again with them and is not written. The models
//! and pipelines of embedding are in `embedding.rs`.

use super::{Cx, Item, Load, Phase, Script, Space, ident, qualified, schema_object};
use crate::catalog::{ElementTableDesc, EndpointDesc, GraphDesc, GraphMode, LabelDesc, QualifiedName, SYS_GRAPH};
use crate::error::Result;
use crate::index::ADJACENCY_METHOD;

mod embedding;

/// The suffix of the name of a GQL graph's sequence after a `$`, as CREATE
/// GRAPH names it (`db/graphs/gql/graphs.rs`).
const SEQUENCE: &str = "SEQ";

/// `names` written as a list of identifiers.
fn listed(names: &[String]) -> String {
    names.iter().map(|n| ident(n)).collect::<Vec<_>>().join(", ")
}

/// The endpoint `e`, written after SOURCE or DESTINATION.
fn endpoint(e: &EndpointDesc) -> String {
    format!("KEY ({}) REFERENCES {} ({})", listed(&e.columns), ident(&e.vertex), listed(&e.references))
}

/// The label `label` and its properties, as an element table definition
/// writes them.
fn labelled(label: &LabelDesc) -> String {
    if label.properties.is_empty() {
        return format!("LABEL {} NO PROPERTIES", ident(&label.name));
    }
    let each: Vec<String> = label.properties.iter().map(|p| format!("{} AS {}", p.expression, ident(&p.name))).collect();
    format!("LABEL {} PROPERTIES ({})", ident(&label.name), each.join(", "))
}

/// The element table definition of `e`.
fn element(e: &ElementTableDesc) -> String {
    let mut parts = vec![format!("{} AS {} KEY ({})", e.from_text(), ident(&e.alias), listed(&e.key))];
    if let Some(ends) = &e.endpoints {
        if ends.undirected {
            parts.push("UNDIRECTED".to_owned());
        }
        parts.push(format!("SOURCE {} DESTINATION {}", endpoint(&ends.source), endpoint(&ends.destination)));
    }
    parts.extend(e.labels.iter().map(labelled));
    parts.join(" ")
}

/// The CREATE PROPERTY GRAPH of `g`.
fn property_graph(g: &GraphDesc) -> String {
    let tables = |of: Vec<&ElementTableDesc>| of.into_iter().map(element).collect::<Vec<_>>().join(", ");
    let edges: Vec<&ElementTableDesc> = g.edges().collect();
    let edges = if edges.is_empty() { String::new() } else { format!(" EDGE TABLES ({})", tables(edges)) };
    let mut sql = format!("CREATE PROPERTY GRAPH {} VERTEX TABLES ({}){edges}", qualified(&g.name), tables(g.vertices().collect()));
    sql.push_str(match g.mode {
        GraphMode::Enforced => " OPTIONS (ENFORCED MODE)",
        GraphMode::Trusted => " OPTIONS (TRUSTED MODE)",
    });
    if g.invoker {
        sql.push_str(" WITH INVOKER RIGHTS");
    }
    sql
}

/// The item of the property graph `g`. It needs its tables and what its
/// properties read, and the adjacency indexes of its edge tables.
fn property_graph_item(cx: &Cx<'_>, g: &GraphDesc) -> Item {
    let tables = g.elements.iter().filter(|e| e.query.is_none()).map(|e| e.table.clone());
    let relations = tables.chain(g.reads.iter().cloned()).map(|t| (Space::Relation, t));
    let adjacency = g
        .edges()
        .flat_map(|e| cx.st.catalog.indexes(&e.table))
        .filter(|ix| ix.method == ADJACENCY_METHOD && !ix.unique)
        .map(|ix| (Space::Index, super::global(&ix.name)));
    Item::new(Phase::After, "PROPERTY GRAPH", property_graph(g))
        .defining(Space::Graph, &g.name)
        .needing(Space::Schema, &schema_object(&g.name.auth))
        .needing_all(relations.chain(adjacency).collect::<Vec<_>>())
        // Its queries and properties' expressions name what they read as written.
        .naming(&g.names)
        .acted_by(cx.acting(&g.name.auth))
}

/// Adds the GQL graph `g`, of graph type `typed` if any, its CREATE
/// GRAPH, the loads of its tables, and its sequence's place.
///
/// # Errors
///
/// The sequence's counter cannot be read.
fn gql_graph(cx: &Cx<'_>, (g, typed): (&QualifiedName, Option<&QualifiedName>), script: &mut Script) -> Result<()> {
    let acting = cx.acting(&g.auth);
    let typing = typed.map_or_else(|| "ANY".to_owned(), |t| format!("TYPED {}", qualified(t)));
    let tables: Vec<QualifiedName> =
        cx.st.catalog.graph(g).map(|d| d.elements.iter().map(|e| e.table.clone()).collect()).unwrap_or_default();
    let sequence = QualifiedName { auth: g.auth.clone(), ident: format!("{}${SEQUENCE}", g.ident) };
    let mut made = Item::new(Phase::Before, "GRAPH", format!("CREATE GRAPH {} {typing}", qualified(g)))
        .defining(Space::Graph, g)
        .needing(Space::Schema, &schema_object(&g.auth))
        .acted_by(acting.clone());
    made.defines.push((Space::Sequence, sequence.clone()));
    made.defines.extend(tables.iter().map(|t| (Space::Relation, t.clone())));
    if let Some(t) = typed {
        made = made.needing(Space::GraphType, t);
    }
    script.push(made);
    // Its vertices' tables come first, so its edges' references hold as they load.
    for table in &tables {
        let Some(desc) = cx.st.catalog.table(table) else { continue };
        let columns = desc.columns.iter().enumerate().filter(|(_, c)| c.generated.is_none()).map(|(at, _)| at).collect();
        script.loads.push(Load {
            table: table.clone(),
            columns,
            always: Vec::new(),
            kept: Vec::new(),
            only: false,
            acting: acting.clone(),
        });
    }
    let Some(seq) = cx.st.catalog.sequences().into_iter().find(|s| s.name == sequence) else { return Ok(()) };
    let next = cx.st.sequences.base(seq)?;
    if next != seq.origin {
        let sql = format!("ALTER SEQUENCE {} RESTART WITH {next}", qualified(&sequence));
        script.push(Item::new(Phase::After, "SEQUENCE", sql).of(&sequence).needing(Space::Graph, g).acted_by(acting));
    }
    Ok(())
}

/// Adds the graph types, GQL graphs, property graphs, embedding models
/// and vector pipelines of the schemas scripted to `script`.
///
/// # Errors
///
/// A GQL graph's sequence's counter cannot be read.
pub(super) fn add(cx: &Cx<'_>, script: &mut Script) -> Result<()> {
    let gql = cx.st.catalog.gql();
    for t in gql.graph_types().into_iter().filter(|t| cx.holds(&t.name.auth)) {
        script.push(
            Item::new(Phase::Before, "GRAPH TYPE", t.definition.clone())
                .defining(Space::GraphType, &t.name)
                .needing(Space::Schema, &schema_object(&t.name.auth))
                .acted_by(cx.acting(&t.name.auth)),
        );
    }
    for g in gql.gql_graphs().into_iter().filter(|g| cx.holds(&g.name.auth)) {
        gql_graph(cx, (&g.name, g.graph_type.as_ref()), script)?;
    }
    // A schema's SYS_GRAPH is the graph the database keeps of its node and
    // edge tables, made again as they are (§4.2).
    for g in cx.st.catalog.graphs().into_iter().filter(|g| g.name.ident != SYS_GRAPH) {
        if cx.holds(&g.name.auth) && gql.gql_graph(&g.name).is_none() {
            script.push(property_graph_item(cx, g));
        }
    }
    embedding::add(cx, script);
    Ok(())
}

/// Whether the table or sequence `name` is one a GQL graph made, which
/// CREATE GRAPH makes again, and whose rows this family loads.
pub(super) fn made_by_graph(cx: &Cx<'_>, name: &QualifiedName) -> bool {
    cx.st.catalog.gql().gql_graphs().into_iter().any(|g| {
        let sequence = name.auth == g.name.auth && name.ident == format!("{}${SEQUENCE}", g.name.ident);
        sequence || cx.st.catalog.graph(&g.name).is_some_and(|d| d.elements.iter().any(|e| e.table == *name))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{ElementKind, Endpoints, PropertyDesc};
    use crate::value::DataType;

    /// The endpoint of the vertex table `vertex` by column `column`.
    fn end(vertex: &str, column: &str) -> EndpointDesc {
        EndpointDesc { vertex: vertex.to_owned(), columns: vec![column.to_owned()], references: vec!["ID".to_owned()] }
    }

    /// Verifies: [EXTENSION] RULES.md D4177. An edge table is written with
    /// its alias, key, ends by KEY and REFERENCES, and each label with its
    /// properties, or NO PROPERTIES.
    #[test]
    fn an_element_table_is_written_whole() {
        let property = PropertyDesc { name: "w".to_owned(), expression: "\"W\" * 2".to_owned(), data_type: DataType::Boolean };
        let e = ElementTableDesc {
            alias: "KNOWS".to_owned(),
            table: QualifiedName { auth: "S".to_owned(), ident: "K".to_owned() },
            kind: ElementKind::Edge,
            key: vec!["ID".to_owned()],
            labels: vec![
                LabelDesc { name: "KNOWS".to_owned(), properties: vec![property] },
                LabelDesc { name: "Met".to_owned(), properties: Vec::new() },
            ],
            endpoints: Some(Endpoints { source: end("P", "A"), destination: end("P", "B"), undirected: true }),
            query: None,
        };
        assert_eq!(
            element(&e),
            "S.K AS KNOWS KEY (ID) UNDIRECTED SOURCE KEY (A) REFERENCES P (ID) DESTINATION KEY (B) REFERENCES P (ID) \
             LABEL KNOWS PROPERTIES (\"W\" * 2 AS \"w\") LABEL \"Met\" NO PROPERTIES"
        );
    }
}
