//! \[EXTENSION\] SCRIPT DATABASE (RULES.md D4160 to D4180). It writes the
//! SQL that makes the database's objects again, or those of the schemas it
//! names, as the rows of a cursor, one statement to a row, in an order
//! that runs. WITH DATA adds an INSERT for each row of each table, and
//! WITH DATA FILES the query of each table's rows, which a client writes to
//! a file and the script imports (`\dump`).
//!
//! It is one statement, so it reads one snapshot, the definitions its
//! call sees and every table's rows as of the same transaction's snapshot,
//! while writers go on (RULES.md D29, D4161). It runs as BACKUP DATABASE
//! does, of the owner or a holder of BACKUP, and reads every table without
//! its privileges, as a backup does (D4162).
//!
//! Each family of objects adds its statements as `Item`s, each saying
//! what it defines and what it needs. The items are put in order by
//! Kahn's algorithm (`script/order.rs`, D4163), the rows between the
//! definitions they need and those that would check or index them.

use std::sync::Arc;

use super::super::area::commands;
use super::super::stream::Stream;
use super::super::{Cursor, Session, State};
use crate::binder::OutColumn;
use crate::catalog::{QualifiedName, identifier};
use crate::error::{Code, Result, SqlError, SqlState};
use crate::exec::RowIter;
use crate::parser::{Parser, ScriptRows, ScriptStatement};
use crate::storage::Row;
use crate::system::{BACKUP, cardinal, holds_well_known, identifier as identifier_column, number, text, text_column};
use crate::txn::Txn;
use crate::value::{MAX_CHARACTER_LENGTH, Value};

mod database;
mod extended;
mod grants;
mod graphs;
mod indexes;
mod order;
mod rows;
mod tables;
mod texts;
mod types;

/// \[EXTENSION\] The longest kind of object a row names, OBJECT_KIND's length.
const KIND_LENGTH: u32 = 64;
/// \[EXTENSION\] The columns of the script's rows, in order.
const COLUMNS: [&str; 5] = ["PHASE", "OBJECT_KIND", "OBJECT_SCHEMA", "OBJECT_NAME", "STATEMENT"];

/// Where a statement of the script falls, before the rows, among them, or
/// after them (RULES.md D4163).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Phase {
    /// What the rows need: the definitions of the objects and their
    /// columns.
    Before,
    /// The rows, and what the loading of them needs alone.
    Rows,
    /// What would check, index or fire on the rows as they are loaded:
    /// foreign keys, indexes, triggers and assertions, and then the
    /// privileges and the remarks.
    After,
}

impl Phase {
    /// Its number, the column PHASE.
    fn number(self) -> usize {
        match self {
            Phase::Before => 1,
            Phase::Rows => 2,
            Phase::After => 3,
        }
    }
}

/// The kinds of name an object is known by in the order, so a name that
/// two kinds share is two names (RULES.md D4163).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) enum Space {
    /// A schema, its name the `auth` of a name whose `ident` is empty.
    Schema,
    /// A table or a view, which share their names [ISO/IEC 9075:1992 §11.3 SR2].
    Relation,
    /// A domain.
    Domain,
    /// A user-defined type, distinct or structured.
    Type,
    /// A collation.
    Collation,
    /// A sequence generator.
    Sequence,
    /// An SQL-invoked routine, by its specific name.
    Routine,
    /// An SQL-server module.
    Module,
    /// A property graph, or a GQL graph.
    Graph,
    /// A graph type.
    GraphType,
    /// An embedding model.
    Model,
    /// A registered XML Schema.
    XmlSchema,
    /// A registered XQuery module.
    XQueryModule,
    /// A role, its name the `ident` of a name whose `auth` is empty.
    Role,
    /// A user, named as a role is.
    User,
    /// An extension, named as a role is.
    Extension,
    /// An index, named as a role is, as index names are the catalog's.
    Index,
    /// A spatial reference system, by its number, named as a role is.
    Spatial,
    /// Anything else a later statement may need, by a name its family
    /// chooses.
    Other,
}

/// Whom a statement runs as. The script runs as the database's owner, and
/// says so again only where another must run one (RULES.md D4165).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Acting {
    /// The database's owner, who runs the script.
    Owner,
    /// A user other than the owner, by SET SESSION AUTHORIZATION.
    User(String),
    /// A role, by SET ROLE as the owner.
    Role(String),
}

/// A statement of the script.
#[derive(Debug, Clone)]
pub(super) struct Item {
    /// Where it falls.
    pub phase: Phase,
    /// What it defines, as the column OBJECT_KIND shows it.
    pub kind: &'static str,
    /// The object it is of, its schema and name, as the columns show them.
    /// A name whose `ident` is empty names a schema, and one whose `auth`
    /// is empty an object of no schema.
    pub object: Option<QualifiedName>,
    /// The names it defines, which a later statement may need.
    pub defines: Vec<(Space, QualifiedName)>,
    /// The names it needs defined before it.
    pub needs: Vec<(Space, QualifiedName)>,
    /// Whom it runs as.
    pub acting: Acting,
    /// The statement.
    pub sql: String,
    /// The schema its unqualified names resolve in, set as the session's
    /// default before it, if its text was kept with one.
    pub names: Option<String>,
    /// Whether it runs with no transaction open, so a COMMIT precedes it.
    pub outside: bool,
}

impl Item {
    /// A statement `sql` of phase `phase`, defining an object of kind
    /// `kind`, run by the owner, needing nothing.
    pub(super) fn new(phase: Phase, kind: &'static str, sql: String) -> Item {
        Item { phase, kind, object: None, defines: Vec::new(), needs: Vec::new(), acting: Acting::Owner, sql, names: None, outside: false }
    }

    /// It, of the object `name`, which it defines in `space`.
    pub(super) fn defining(mut self, space: Space, name: &QualifiedName) -> Item {
        self.object = Some(name.clone());
        self.defines.push((space, name.clone()));
        self
    }

    /// It, of the object `name`, defining nothing more.
    pub(super) fn of(mut self, name: &QualifiedName) -> Item {
        self.object = Some(name.clone());
        self
    }

    /// It, needing `name` of `space` too.
    pub(super) fn needing(mut self, space: Space, name: &QualifiedName) -> Item {
        self.needs.push((space, name.clone()));
        self
    }

    /// It, needing each of `names` too.
    pub(super) fn needing_all(mut self, names: impl IntoIterator<Item = (Space, QualifiedName)>) -> Item {
        self.needs.extend(names);
        self
    }

    /// It, run as `acting`.
    pub(super) fn acted_by(mut self, acting: Acting) -> Item {
        self.acting = acting;
        self
    }

    /// It, its unqualified names resolved in `schema`, the session's
    /// default schema as it runs.
    pub(super) fn naming(mut self, schema: &str) -> Item {
        self.names = Some(schema.to_owned());
        self
    }

    /// It, run with no transaction open, so a COMMIT comes before it.
    pub(super) fn outside(mut self) -> Item {
        self.outside = true;
        self
    }
}

/// The rows of a table the script loads, of its columns that take a
/// value, by their positions.
#[derive(Debug, Clone)]
pub(super) struct Load {
    /// The table.
    pub table: QualifiedName,
    /// The positions of the columns given values.
    pub columns: Vec<usize>,
    /// The identity columns GENERATED ALWAYS among them, whose values are
    /// given OVERRIDING SYSTEM VALUE [ISO/IEC 9075-2:2023 §14.11 SR13b].
    pub always: Vec<usize>,
    /// The columns among them whose values the system draws, which keep
    /// theirs by OVERRIDING SYSTEM VALUE [§14.11 GR7e ii] (RULES.md D4179).
    pub kept: Vec<usize>,
    /// Whether it is a typed table with subtables, whose own rows are read
    /// by ONLY [ISO/IEC 9075-2:2023 §7.6 SR18].
    pub only: bool,
    /// Whom its rows are loaded as.
    pub acting: Acting,
}

/// What the families add the script's statements to.
#[derive(Debug, Default)]
pub(super) struct Script {
    /// The statements, in the order added, which breaks ties of the order.
    pub items: Vec<Item>,
    /// The tables whose rows are loaded, in the order added.
    pub loads: Vec<Load>,
}

impl Script {
    /// Adds `item`.
    pub(super) fn push(&mut self, item: Item) {
        self.items.push(item);
    }
}

/// What a family reads to write its statements.
pub(super) struct Cx<'a> {
    /// The state of the statement's call, its definitions.
    pub st: &'a Arc<State>,
    /// The schemas named, none if every schema is scripted.
    pub named: &'a [String],
    /// The database's owner.
    pub owner: &'a str,
    /// What is asked of the rows.
    pub rows: ScriptRows,
}

impl Cx<'_> {
    /// Whether the objects of schema `schema` are scripted.
    pub(super) fn holds(&self, schema: &str) -> bool {
        self.named.is_empty() || self.named.iter().any(|s| s == schema)
    }

    /// Whether what is the database's and of no schema is scripted, its
    /// settings, users, roles and extensions. It is when no schema is
    /// named (RULES.md D4164).
    pub(super) fn whole(&self) -> bool {
        self.named.is_empty()
    }

    /// Whom the objects of schema `schema` are made by, its owner.
    pub(super) fn acting(&self, schema: &str) -> Acting {
        let owner = self.st.catalog.schema_owner(schema).unwrap_or(schema);
        self.acting_as(owner)
    }

    /// Whom the identifier `who` acts as.
    pub(super) fn acting_as(&self, who: &str) -> Acting {
        if who == self.owner {
            Acting::Owner
        } else if self.st.catalog.roles().is_role(who) {
            Acting::Role(who.to_owned())
        } else {
            Acting::User(who.to_owned())
        }
    }
}

/// `qn` written as a `<schema qualified name>`, each part an identifier,
/// delimited where it must be.
pub(super) fn qualified(qn: &QualifiedName) -> String {
    crate::catalog::qualified_identifier(qn)
}

/// `name` written as an identifier, delimited where it must be.
pub(super) fn ident(name: &str) -> String {
    identifier(name)
}

/// `text` written as a `<character string literal>`.
pub(super) fn literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// The name of schema `schema`, as `Item::object` holds one.
pub(super) fn schema_object(schema: &str) -> QualifiedName {
    QualifiedName::of_schema(schema)
}

/// The name of `name`, an object of no schema, as `Item::object` holds one.
pub(super) fn global(name: &str) -> QualifiedName {
    QualifiedName { auth: String::new(), ident: name.to_owned() }
}

impl Session {
    /// \[EXTENSION\] SCRIPT DATABASE, `sql`, as a cursor of its statements
    /// (RULES.md D4160).
    ///
    /// # Errors
    ///
    /// SQLCODE -102 if it is not one; -103 if it names a schema twice or
    /// one not there; -104 if its user is neither the owner nor a holder
    /// of BACKUP; or as reading a table's rows.
    pub(in crate::db) fn script_rows(&self, sql: &str) -> Result<Cursor> {
        let statement = Parser::new(sql)?.script_statement()?;
        self.open_with((commands::SCRIPT_DATABASE, commands::UNRECOGNIZED), |call| {
            let auth = self.auth().clone();
            self.unnamed(call, None, |st, tx| scripted(st, tx, &auth, &statement))
        })
    }
}

/// The columns and rows of `statement`, run by `auth` in `tx` on `st`.
///
/// # Errors
///
/// As `Session::script_rows`.
fn scripted(st: &Arc<State>, tx: &Txn, auth: &str, statement: &ScriptStatement) -> Result<(Vec<OutColumn>, Stream)> {
    if !holds_well_known(st, auth, BACKUP) {
        let msg = format!(
            "[EXTENSION] only the database's owner, or a user granted the role BACKUP, runs SCRIPT DATABASE, and {auth} is neither"
        );
        return Err(st.operator_refused(auth, "SCRIPT DATABASE").unwrap_or_else(|| SqlError::new(Code::Privilege, msg)));
    }
    let named = named_schemas(st, statement)?;
    let owner = st.users.owner().unwrap_or(auth).to_owned();
    let cx = Cx { st, named: &named, owner: &owner, rows: statement.rows };
    let mut script = Script::default();
    database::add(&cx, &mut script)?;
    types::add(&cx, &mut script)?;
    tables::add(&cx, &mut script)?;
    texts::add(&cx, &mut script)?;
    indexes::add(&cx, &mut script)?;
    graphs::add(&cx, &mut script)?;
    extended::add(&cx, &mut script)?;
    grants::add(&cx, &mut script)?;
    grants::privileges_needed(&mut script.items);
    let items = order::ordered(script.items);
    let (rest, reads) = emitted(&cx, items, script.loads, tx)?;
    Ok((columns(), Stream::of_rows(st, rest, reads)))
}

/// The schemas `statement` names, each checked there and named once.
///
/// # Errors
///
/// SQLCODE -103 for a schema named twice, or one not there (SQLSTATE
/// 3F000).
fn named_schemas(st: &State, statement: &ScriptStatement) -> Result<Vec<String>> {
    let mut named: Vec<String> = Vec::new();
    for (schema, at) in &statement.schemas {
        if named.contains(schema) {
            return Err(SqlError::new(Code::SyntaxRule, format!("[EXTENSION] SCRIPT DATABASE names the schema {schema} twice")).or_at(*at));
        }
        if !st.catalog.schema_exists(schema) {
            let msg = format!("[EXTENSION] SCRIPT DATABASE names {schema}, and there is no schema {schema}");
            return Err(SqlError::new(Code::SyntaxRule, msg).with_state(SqlState::INVALID_SCHEMA_NAME).or_at(*at));
        }
        named.push(schema.clone());
    }
    Ok(named)
}

/// The columns of the script's rows.
fn columns() -> Vec<OutColumn> {
    let [phase, kind, schema, name, statement] = COLUMNS;
    let descs = [
        cardinal(phase, true),
        text_column((kind, KIND_LENGTH), true),
        identifier_column(schema, false),
        identifier_column(name, false),
        text_column((statement, MAX_CHARACTER_LENGTH), true),
    ];
    descs
        .into_iter()
        .map(|c| OutColumn { name: Some(c.name), collation: None, data_type: c.data_type, not_null: c.not_null, origin: None })
        .collect()
}

/// A row of the script, of phase `phase`, for `item`'s kind and object,
/// holding `sql`.
fn row_of(phase: Phase, kind: &str, object: Option<&QualifiedName>, sql: String) -> Row {
    let part = |s: &str| if s.is_empty() { Value::Null } else { text(s) };
    let (schema, name) = object.map_or((Value::Null, Value::Null), |o| (part(&o.auth), part(&o.ident)));
    vec![number(phase.number()), text(kind), schema, name, Value::Char(sql.into())]
}

/// The rows that make `to` act in place of `from`, each of phase `phase`
/// (RULES.md D4165).
fn switched(cx: &Cx<'_>, phase: Phase, from: &Acting, to: &Acting) -> Vec<Row> {
    if from == to {
        return Vec::new();
    }
    let session = |who: &str| format!("SET SESSION AUTHORIZATION {}", literal(&ident(who)));
    let sql = match (from, to) {
        (Acting::Role(_), Acting::Owner) => vec!["SET ROLE NONE".to_owned()],
        (Acting::User(_), Acting::Owner) => vec![session(cx.owner)],
        (Acting::Owner | Acting::Role(_), Acting::Role(r)) => vec![format!("SET ROLE {}", ident(r))],
        (Acting::User(_), Acting::Role(r)) => vec![session(cx.owner), format!("SET ROLE {}", ident(r))],
        (Acting::Owner | Acting::Role(_) | Acting::User(_), Acting::User(u)) => vec![session(u)],
        (Acting::Owner, Acting::Owner) => Vec::new(),
    };
    // A session's user and role are set only between transactions (ISO/IEC
    // 9075-2:2023 §19.2 GR1, §19.3 GR1), so what was made is committed first.
    std::iter::once(COMMIT.to_owned()).chain(sql).map(|s| row_of(phase, AUTHORIZATION, None, s)).collect()
}

/// What ends a transaction of the script, before its user changes and at
/// its end, so what it made is kept whether or not its client commits
/// each statement.
const COMMIT: &str = "COMMIT";

/// \[EXTENSION\] The kind of a row that changes whom the script acts as.
const AUTHORIZATION: &str = "AUTHORIZATION";

/// The rows of the script, `items` in order, with the rows of `loads`
/// between those before and those after, read in `tx`, and the tables
/// they read. The script ends as the owner.
///
/// # Errors
///
/// A table's rows cannot be opened.
fn emitted(cx: &Cx<'_>, items: Vec<Item>, loads: Vec<Load>, tx: &Txn) -> Result<(RowIter, Arc<[QualifiedName]>)> {
    let (before, after): (Vec<Item>, Vec<Item>) = items.into_iter().partition(|i| i.phase != Phase::After);
    let mut now = Running { acting: Acting::Owner, names: None };
    let head = sequenced(cx, before, &mut now);
    let (loaded, reads, acting) = rows::loaded(cx, loads, (tx, now.acting))?;
    now.acting = acting;
    let mut tail = sequenced(cx, after, &mut now);
    tail.extend(switched(cx, Phase::After, &now.acting, &Acting::Owner));
    tail.push(row_of(Phase::After, COMMIT, None, COMMIT.to_owned()));
    let rest: RowIter = Box::new(head.into_iter().map(Ok).chain(loaded).chain(tail.into_iter().map(Ok)));
    Ok((rest, reads))
}

/// Whom the script acts as, and in what default schema, as it runs.
struct Running {
    /// Whom it acts as.
    acting: Acting,
    /// The default schema it last set, none before the first.
    names: Option<String>,
}

/// The rows of `items`, in order, each after those that make its acting
/// act from `now`'s, set its default schema, and end the transaction
/// before it if it runs outside one. `now` is left as the last item's.
fn sequenced(cx: &Cx<'_>, items: Vec<Item>, now: &mut Running) -> Vec<Row> {
    let mut rows = Vec::with_capacity(items.len());
    for item in items {
        let switch = switched(cx, item.phase, &now.acting, &item.acting);
        let committed = !switch.is_empty();
        rows.extend(switch);
        if let Some(names) = item.names.as_ref().filter(|n| now.names.as_ref() != Some(*n)) {
            rows.push(row_of(item.phase, DEFAULT_SCHEMA, None, format!("SET SCHEMA {}", literal(&ident(names)))));
            now.names = Some(names.clone());
        }
        if item.outside && !committed {
            rows.push(row_of(item.phase, COMMIT, None, COMMIT.to_owned()));
        }
        rows.push(row_of(item.phase, item.kind, item.object.as_ref(), item.sql));
        now.acting = item.acting;
    }
    rows
}

/// \[EXTENSION\] The kind of a row that sets the default schema its next
/// statements' unqualified names resolve in.
const DEFAULT_SCHEMA: &str = "SCHEMA";
