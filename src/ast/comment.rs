//! \[EXTENSION\] The parsed form of COMMENT ON (RULES.md D3580,
//! `parser/comment.rs`), which sets or takes away the remark on a named
//! object.

use super::{RoutineDesignator, TableName};

/// \[EXTENSION\] `<comment statement>` ::= COMMENT ON `<commented object>`
/// IS `<comment text>`.
#[derive(Debug, Clone)]
pub struct CommentStatement {
    /// The `<commented object>`.
    pub object: CommentObject,
    /// The `<comment text>`, none for NULL. An empty text takes the remark
    /// away as NULL does.
    pub text: Option<String>,
}

/// \[EXTENSION\] `<commented object>`, the object a remark is on, as
/// written. Each name of a schema object written without its schema is of
/// the session's default schema [ISO/IEC 9075:1992 §5.4 SR8b].
#[derive(Debug, Clone)]
pub enum CommentObject {
    /// SCHEMA `<schema name>`, its catalog's name if written, its own, and
    /// where it begins.
    Schema {
        /// The `<catalog name>`, if written.
        catalog: Option<String>,
        /// The `<unqualified schema name>`.
        name: String,
        /// Where it begins.
        at: usize,
    },
    /// TABLE `<table name>`, of a base table or a view.
    Table(TableName),
    /// VIEW `<table name>`, of a view alone.
    View(TableName),
    /// COLUMN `<table name>` . `<column name>`, of a table or a view.
    Column(TableName, String),
    /// CONSTRAINT `<constraint name>` ON `<table name>`.
    TableConstraint(TableName, TableName),
    /// CONSTRAINT `<constraint name>` ON DOMAIN `<domain name>`.
    DomainConstraint(TableName, TableName),
    /// ASSERTION `<constraint name>`.
    Assertion(TableName),
    /// DOMAIN `<domain name>`.
    Domain(TableName),
    /// COLLATION `<collation name>`.
    Collation(TableName),
    /// SEQUENCE `<sequence generator name>`.
    Sequence(TableName),
    /// TYPE `<schema-resolved user-defined type name>`.
    Type(TableName),
    /// A `<specific routine designator>` [ISO/IEC 9075-2:2023 §10.6].
    Routine(RoutineDesignator),
    /// TRIGGER `<trigger name>`.
    Trigger(TableName),
    /// MODULE `<SQL-server module name>`.
    Module(TableName),
    /// INDEX `<index name>`, where it begins.
    Index(String, usize),
    /// PROPERTY GRAPH `<property graph name>`.
    PropertyGraph(TableName),
    /// GRAPH TYPE `<graph type name>`.
    GraphType(TableName),
    /// GRAPH `<graph name>`, of a GQL graph.
    GqlGraph(TableName),
    /// \[EMBEDDING | EXTERNAL\] MODEL `<model name>`.
    Model(TableName),
    /// VECTOR PIPELINE `<pipeline name>`.
    Pipeline(TableName),
    /// EXTENSION `<extension name>`, where it begins.
    Extension(String, usize),
    /// XML SCHEMA `<registered XML Schema name>`.
    XmlSchema(TableName),
    /// XQUERY MODULE `<XQuery module name>`.
    XQueryModule(TableName),
    /// ROLE `<role name>`, where it begins.
    Role(String, usize),
    /// USER `<authorization identifier>`, where it begins.
    User(String, usize),
    /// DATABASE `<catalog name>`, where it begins.
    Database(String, usize),
}

impl CommentObject {
    /// Where it begins in the statement, for the positions of errors.
    pub fn at(&self) -> usize {
        match self {
            CommentObject::Schema { at, .. }
            | CommentObject::Index(_, at)
            | CommentObject::Extension(_, at)
            | CommentObject::Role(_, at)
            | CommentObject::User(_, at)
            | CommentObject::Database(_, at) => *at,
            CommentObject::Table(n)
            | CommentObject::View(n)
            | CommentObject::Column(n, _)
            | CommentObject::TableConstraint(n, _)
            | CommentObject::DomainConstraint(n, _)
            | CommentObject::Assertion(n)
            | CommentObject::Domain(n)
            | CommentObject::Collation(n)
            | CommentObject::Sequence(n)
            | CommentObject::Type(n)
            | CommentObject::Trigger(n)
            | CommentObject::Module(n)
            | CommentObject::PropertyGraph(n)
            | CommentObject::GraphType(n)
            | CommentObject::GqlGraph(n)
            | CommentObject::Model(n)
            | CommentObject::Pipeline(n)
            | CommentObject::XmlSchema(n)
            | CommentObject::XQueryModule(n) => n.at,
            CommentObject::Routine(d) => d.name.at,
        }
    }
}
