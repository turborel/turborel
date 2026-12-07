//! \[EXTENSION\] The schemas and base tables of a script (RULES.md D4170,
//! D4171). Each schema is made by CREATE SCHEMA, run by its owner, and
//! names its owner unless that is the database's. Each base table is
//! made by one CREATE TABLE, run by its schema's owner, that writes its
//! columns, periods and constraints, how it is typed, temporary,
//! versioned or partitioned, and its engine and options. A partition
//! follows its parent, in the order its tree gave them.
//!
//! Each table whose rows are kept is loaded, but a partitioned table,
//! whose rows are its partitions', and a temporary one, whose rows are a
//! session's. After the rows come its foreign keys and the CHECKs that
//! read other tables (`tables/constraints.rs`), and each identity column
//! is restarted where its generator stood [ISO/IEC 9075-2:2023 §11.20].
//!
//! A table another statement makes is left to it. These are the tables of
//! DEFINITION_SCHEMA, a system-versioned table's history and an
//! assertion's totals; the MODULE schema's declared temporary tables; a
//! GQL graph's tables; and the table of chunks of a hybrid index that
//! embeds its text. A node or edge table is made AS NODE or AS EDGE, its
//! pseudo-columns left to that, and its rows keep their identities, the
//! node tables' loaded before the edge tables' (RULES.md D4179).

mod columns;
mod constraints;

use super::{Acting, Cx, Item, Load, Phase, Script, Space, global, ident, qualified, schema_object};
use crate::ast::TemporaryKind;
use crate::catalog::{
    Catalog, ColumnDesc, ConstraintKind, EXPRESSION_PART, Generated, GraphColumn, NativeKind, PartitionKey, QualifiedName, TableDesc,
};
use crate::error::Result;
use crate::index::vector::hybrid::{CHUNKS_SUFFIX, embeds};
use crate::lexer::kw;
use crate::system::DEFINITION_SCHEMA;
use constraints::{Placed, Who};

/// \[EXTENSION\] The kind of a statement that makes a schema.
const SCHEMA: &str = "SCHEMA";
/// \[EXTENSION\] The kind of a statement that makes a table.
const TABLE: &str = "TABLE";
/// \[EXTENSION\] The kind of a statement that restarts an identity column.
const IDENTITY: &str = "IDENTITY";

/// Adds the statements of the schemas and tables `cx` scripts to `script`.
///
/// # Errors
///
/// SQLCODE -910 if an identity column's generator cannot be read.
pub(super) fn add(cx: &Cx<'_>, script: &mut Script) -> Result<()> {
    for schema in cx.st.catalog.schemas() {
        if cx.holds(schema) && !system_schema(schema) {
            script.push(schema_item(cx, schema));
        }
    }
    let catalog = &*cx.st.catalog;
    let made = Implicit::of(catalog);
    let kept: Vec<&TableDesc> = catalog.tables().into_iter().filter(|t| cx.holds(&t.name.auth) && !made.covers(t)).collect();
    let partitioning = catalog.partitioning();
    let (mut partitions, mut tables): (Vec<&TableDesc>, Vec<&TableDesc>) =
        kept.into_iter().partition(|t| partitioning.of(&t.name).is_some());
    partitions.sort_by_key(|t| partitioning.of(&t.name).map(|o| o.id));
    // An edge's endpoints are checked as it is loaded, so the edge tables'
    // rows come after the node tables'.
    tables.sort_by_key(|t| t.native() == Some(NativeKind::Edge));
    for desc in tables.into_iter().chain(partitions) {
        table(cx, script, desc)?;
    }
    Ok(())
}

/// Whether `schema` is one the database makes, of no user's definition.
fn system_schema(schema: &str) -> bool {
    schema == DEFINITION_SCHEMA || schema == kw::MODULE
}

/// The CREATE SCHEMA of `schema`, run by its owner.
fn schema_item(cx: &Cx<'_>, schema: &str) -> Item {
    let acting = cx.acting(schema);
    let owner = cx.st.catalog.schema_owner(schema).unwrap_or(schema);
    let authorized = format!("CREATE SCHEMA {} AUTHORIZATION {}", ident(schema), ident(owner));
    let (sql, needed) = match &acting {
        Acting::Owner => (format!("CREATE SCHEMA {}", ident(schema)), None),
        Acting::Role(r) => (authorized, Some((Space::Role, global(r)))),
        Acting::User(u) => (authorized, Some((Space::User, global(u)))),
    };
    Item::new(Phase::Before, SCHEMA, sql).defining(Space::Schema, &schema_object(schema)).needing_all(needed).acted_by(acting)
}

/// The tables another statement makes, which the script leaves to it.
struct Implicit {
    /// The tables of chunks of the hybrid indexes that embed their text.
    chunks: Vec<QualifiedName>,
    /// The GQL graphs, whose tables are named after them.
    graphs: Vec<QualifiedName>,
}

impl Implicit {
    /// Those of `catalog`.
    fn of(catalog: &dyn Catalog) -> Implicit {
        let indexes = catalog.tables().into_iter().flat_map(|t| catalog.indexes(&t.name));
        let embedding = indexes.filter(|ix| embeds(&ix.method, &ix.options));
        let chunks =
            embedding.map(|ix| QualifiedName { auth: ix.table.auth.clone(), ident: format!("{}{CHUNKS_SUFFIX}", ix.name) }).collect();
        let graphs = catalog.gql().gql_graphs().into_iter().map(|g| g.name.clone()).collect();
        Implicit { chunks, graphs }
    }

    /// Whether another statement makes `desc`.
    fn covers(&self, desc: &TableDesc) -> bool {
        let name = &desc.name;
        let graph = |g: &QualifiedName| g.auth == name.auth && name.ident.starts_with(&format!("{}$", g.ident));
        let declared = desc.temporary.is_some_and(|t| t.kind == TemporaryKind::Declared);
        let made = self.chunks.contains(name) || self.graphs.iter().any(graph);
        system_schema(&name.auth) || declared || made
    }
}

/// Adds the statements of the table `desc` to `script`: its CREATE TABLE,
/// the constraints added apart, the restarts of its identity columns,
/// and the load of its rows.
///
/// # Errors
///
/// As `restarts`.
fn table(cx: &Cx<'_>, script: &mut Script, desc: &TableDesc) -> Result<()> {
    let catalog = &*cx.st.catalog;
    let acting = cx.acting(&desc.name.auth);
    let names = names_of(desc);
    let of = catalog.partitioning().of(&desc.name);
    let placed = constraints::placed(catalog, desc, &Who { acting: &acting, names }, of.is_some());
    let mut needs = columns::needs(desc);
    needs.extend(placed.needs.iter().cloned());
    needs.push((Space::Schema, schema_object(&desc.name.auth)));
    needs.extend(of.map(|o| (Space::Relation, o.parent.clone())));
    if let Some(typed) = &desc.typed {
        needs.push((Space::Type, typed.udt.clone()));
        needs.extend(typed.supertable.iter().map(|s| (Space::Relation, s.clone())));
    }
    let item = Item::new(Phase::Before, TABLE, create(cx, desc, &placed)).defining(Space::Relation, &desc.name);
    let item = item.needing_all(needs).acted_by(acting.clone());
    script.push(match names {
        Some(schema) => item.naming(schema),
        None => item,
    });
    placed.added.into_iter().for_each(|i| script.push(i));
    if of.is_none() {
        restarts(cx, desc)?.into_iter().for_each(|i| script.push(i.acted_by(acting.clone())));
    }
    if desc.temporary.is_none() && !catalog.partitioning().is_partitioned(&desc.name) {
        let columns::Loaded { columns, always, kept } = columns::loaded(desc);
        let only = catalog.tables().iter().any(|t| t.typed.as_ref().and_then(|s| s.supertable.as_ref()) == Some(&desc.name));
        script.loads.push(Load { table: desc.name.clone(), columns, always, kept, only, acting });
    }
    Ok(())
}

/// The schema the texts `desc`'s CREATE TABLE writes are resolved in.
/// It is that of its first generation expression, else of its first
/// CHECK of its own rows, if it has either.
fn names_of(desc: &TableDesc) -> Option<&str> {
    let generated =
        desc.columns.iter().find_map(|c| if let Some(Generated::Expression(g)) = &c.generated { Some(g.names.as_str()) } else { None });
    let check = desc.constraints.iter().find_map(|c| match &c.kind {
        ConstraintKind::Check { names, reads, .. } => reads.iter().all(|r| *r == desc.name).then_some(names.as_str()),
        ConstraintKind::NotNull(_) | ConstraintKind::Unique { .. } | ConstraintKind::ForeignKey(_) | ConstraintKind::Connection(_) => None,
    });
    generated.or(check)
}

/// The CREATE TABLE of `desc`, its constraints `placed`.
fn create(cx: &Cx<'_>, desc: &TableDesc, placed: &Placed) -> String {
    let catalog = &*cx.st.catalog;
    let temporary = match desc.temporary.map(|t| t.kind) {
        Some(TemporaryKind::Global) => "GLOBAL TEMPORARY ",
        Some(TemporaryKind::CreatedLocal | TemporaryKind::Declared) => "LOCAL TEMPORARY ",
        None => "",
    };
    let mut sql = format!("CREATE {temporary}TABLE {}", qualified(&desc.name));
    sql.push_str(&contents(catalog, desc, placed));
    match desc.native() {
        Some(NativeKind::Node) => sql.push_str(" AS NODE"),
        Some(NativeKind::Edge) => sql.push_str(" AS EDGE"),
        None => {}
    }
    if cx.st.versioned(&desc.name) {
        sql.push_str(" WITH SYSTEM VERSIONING");
    }
    if let Some(t) = desc.temporary {
        sql.push_str(if t.delete_rows { " ON COMMIT DELETE ROWS" } else { " ON COMMIT PRESERVE ROWS" });
    }
    if let Some(key) = catalog.partitioning().key(&desc.name) {
        sql.push_str(&partition_by(desc, key));
    }
    if desc.temporary.is_none() {
        sql.push_str(" USING ");
        sql.push_str(&ident(&desc.engine));
        let options: Vec<String> = desc.options.iter().map(|(n, v)| format!("{n} = {}", v.to_literal())).collect();
        if !options.is_empty() {
            sql.push_str(" WITH (");
            sql.push_str(&options.join(", "));
            sql.push(')');
        }
    }
    sql
}

/// What follows the name in `desc`'s CREATE TABLE: its partition of
/// clause, its typed table clause, or its table elements.
fn contents(catalog: &dyn Catalog, desc: &TableDesc, placed: &Placed) -> String {
    if let Some(of) = catalog.partitioning().of(&desc.name) {
        return format!(" PARTITION OF {} {}", qualified(&of.parent), of.bound.text());
    }
    let (head, mut elements) = match &desc.typed {
        Some(_) => typed_elements(catalog, desc, placed),
        None => (String::new(), table_elements(catalog, desc, placed)),
    };
    elements.extend(placed.inline.iter().cloned());
    if elements.is_empty() {
        return head;
    }
    format!("{head} ({})", elements.join(", "))
}

/// The `<table element>`s of `desc`, a table no type describes, but its
/// table constraints: its columns, then its periods.
fn table_elements(catalog: &dyn Catalog, desc: &TableDesc, placed: &Placed) -> Vec<String> {
    let mut elements = Vec::new();
    for (c, not_null) in desc.columns.iter().zip(&placed.not_null).filter(|(c, _)| !c.hidden()) {
        let inherited = c.domain.as_ref().and_then(|d| catalog.domain(&d.name)).and_then(|d| d.collation.as_ref());
        elements.push(columns::definition(c, inherited, not_null));
    }
    elements.extend(desc.periods.iter().map(|p| format!("PERIOD FOR {} ({}, {})", ident(&p.name), ident(&p.start), ident(&p.end))));
    elements
}

/// [ISO/IEC 9075-2:2023 §11.3] The `<typed table clause>` of `desc`, its
/// type and supertable, and its `<typed table element>`s but its table
/// constraints. A table no subtable has its `<self-referencing column
/// specification>` [SR11b]. Each originally-defined column, of no column
/// of the supertable, has its `<column options>` [SR11g i].
fn typed_elements(catalog: &dyn Catalog, desc: &TableDesc, placed: &Placed) -> (String, Vec<String>) {
    let Some(typed) = &desc.typed else { return (String::new(), Vec::new()) };
    let mut head = format!(" OF {}", qualified(&typed.udt));
    let mut elements = Vec::new();
    match &typed.supertable {
        Some(s) => {
            head.push_str(" UNDER ");
            head.push_str(&qualified(s));
        }
        None => elements.push(format!("REF IS {} {}", ident(&typed.self_referencing), typed.generation.name())),
    }
    let sup = typed.supertable.as_ref().and_then(|s| catalog.table(s));
    let original = |c: &ColumnDesc| c.name != typed.self_referencing && sup.is_none_or(|s| s.column(&c.name).is_none());
    let written = desc.columns.iter().zip(&placed.not_null).filter(|(c, _)| original(c));
    elements.extend(written.filter_map(|(c, not_null)| columns::options(c, not_null)));
    (head, elements)
}

/// The PARTITION BY clause of `desc`, partitioned by `key`.
fn partition_by(desc: &TableDesc, key: &PartitionKey) -> String {
    let part = |(place, at): (usize, &usize)| match *at {
        EXPRESSION_PART => key.expressions.iter().find(|(p, _)| *p == place).map(|(_, e)| format!("({e})")).unwrap_or_default(),
        column => desc.columns.get(column).map(|c| ident(&c.name)).unwrap_or_default(),
    };
    let parts: Vec<String> = key.columns.iter().enumerate().map(part).collect();
    format!(" PARTITION BY {} ({})", ident(&key.strategy), parts.join(", "))
}

/// [ISO/IEC 9075-2:2023 §11.20] The ALTER TABLE that restarts each
/// identity column of `desc` whose generator has gone past its start, at
/// the value it would give next, where that is within its bounds. So it
/// does each generator the system draws a column's values from, a
/// self-referencing column's in the maximal supertable, which its family
/// shares, and a node's or edge's identity's (RULES.md D4179).
///
/// # Errors
///
/// SQLCODE -910 if a generator's counter cannot be read.
fn restarts(cx: &Cx<'_>, desc: &TableDesc) -> Result<Vec<Item>> {
    let mut items = Vec::new();
    let maximal = desc.typed.as_ref().is_none_or(|t| t.supertable.is_none());
    for c in &desc.columns {
        let s = match &c.generated {
            Some(Generated::Identity(i)) => &i.sequence,
            // A subtable's is its maximal supertable's, restarted there.
            Some(Generated::SystemReference(s)) => {
                if !maximal {
                    continue;
                }
                s
            }
            Some(Generated::Graph(GraphColumn::Node(s) | GraphColumn::Edge(s))) => s,
            Some(
                Generated::Expression(_)
                | Generated::DerivedReference(_)
                | Generated::SystemTime { .. }
                | Generated::Graph(GraphColumn::From | GraphColumn::To),
            )
            | None => continue,
        };
        let next = cx.st.sequences.base(s)?;
        if next == s.start || next < s.minimum || next > s.maximum {
            continue;
        }
        let sql = format!("ALTER TABLE {} ALTER COLUMN {} RESTART WITH {next}", qualified(&desc.name), ident(&c.name));
        items.push(Item::new(Phase::After, IDENTITY, sql).of(&desc.name).needing(Space::Relation, &desc.name));
    }
    Ok(items)
}
