//! Abstract syntax of the statements of privileges [X3.135-1986 §6.6;
//! ISO/IEC 9075:1992 §11.36, §11.37; ISO/IEC 9075-2:2023 §12.2, §12.3,
//! §12.7]. Split from ast/schema.rs (RULES.md R-SIZE-2).

use super::{DropBehavior, Grantor, RoutineDesignator, RoutineType, TableName, TypeName};

/// [ISO/IEC 9075:1992 §11.36] What an `<object name>` names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrivilegeObject {
    /// A table or view.
    Table,
    /// A domain.
    Domain,
    /// A collation [ISO/IEC 9075-2:2023 §11.43].
    Collation,
    /// The character set SQL_TEXT [ISO/IEC 9075-2:2023 §12.3], the one
    /// there is (RULES.md D32, D1445).
    CharacterSet,
    /// A sequence generator [ISO/IEC 9075-2:2023 §11.72].
    Sequence,
    /// A user-defined type [ISO/IEC 9075-2:2023 §12.3].
    Type,
    /// [ISO/IEC 9075-2:2023 §12.3, §10.6] SPECIFIC `<routine type>`
    /// `<specific name>`.
    SpecificRoutine(RoutineType),
    /// [ISO/IEC 9075-2:2023 §12.3, §10.6] `<routine type>` `<member name>`,
    /// its `<data type list>` if written.
    Routine(RoutineType),
    /// [ISO/IEC 9075-4:2006 draft §10.2] MODULE `<module name>`.
    Module,
    /// \[EXTENSION\] PROPERTY GRAPH `<property graph name>` (RULES.md
    /// D140).
    Graph,
    /// \[EXTENSION\] EMBEDDING MODEL `<model name>` (the vector design's
    /// §16).
    Model,
    /// \[EXTENSION\] [ISO/IEC 9075-14:2006 draft §4.7.1] XML SCHEMA
    /// `<registered XML Schema name>`.
    XmlSchema,
    /// \[EXTENSION\] RULES.md D106 XQUERY MODULE `<XQuery module name>`.
    XQueryModule,
}

/// [ISO/IEC 9075:1992 §11.37] `<revoke statement>` ::= REVOKE \[GRANT
/// OPTION FOR\] `<privileges>` ON `<object name>` FROM `<grantee>` \[{,
/// `<grantee>`}...\] `<drop behavior>`
#[derive(Debug, Clone)]
pub struct RevokeStatement {
    /// GRANT OPTION FOR was written. The grant option goes, and the privilege stays.
    pub grant_option_for: bool,
    /// [ISO/IEC 9075-2:2023 §12.7] HIERARCHY OPTION FOR was written. The
    /// hierarchy option of SELECT goes, and the privilege stays.
    pub hierarchy_option_for: bool,
    /// The `<action>`s, or none for ALL PRIVILEGES.
    pub actions: Option<Vec<Action>>,
    /// The `<table name>`, `<domain name>` or `<collation name>`.
    pub table: TableName,
    /// What it names [§11.36].
    pub object: PrivilegeObject,
    /// [ISO/IEC 9075-2:2023 §12.3] Of a routine named by FUNCTION or
    /// ROUTINE, its `<data type list>`, if written.
    pub parameters: Option<Vec<TypeName>>,
    /// The `<grantee>`s. Each is an `<authorization identifier>`, or none for PUBLIC.
    pub grantees: Vec<Option<String>>,
    /// [ISO/IEC 9075-2:2023 §12.7 SR2] GRANTED BY's `<grantor>`, if written.
    pub grantor: Option<Grantor>,
    /// [ISO/IEC 9075-2:2023 §12.3] The `<privilege method list>` of an
    /// `Action::SelectMethods`, in order.
    pub methods: Vec<RoutineDesignator>,
    /// [ISO/IEC 9075-2:2023 §10.6] Of a method named by a `<specific
    /// routine designator>`, FOR `<schema-resolved user-defined type name>`.
    pub udt: Option<TableName>,
    /// The `<drop behavior>`.
    pub behavior: DropBehavior,
}

/// [X3.135-1986 §6.6] `<privilege definition>` ::= GRANT `<privileges>` ON
/// `<table name>` TO `<grantee>` \[{, `<grantee>`}...\] \[WITH GRANT OPTION\]
#[derive(Debug, Clone)]
pub struct PrivilegeDefinition {
    /// The `<action>`s, or none for ALL PRIVILEGES.
    pub actions: Option<Vec<Action>>,
    /// The `<table name>`, `<domain name>` or `<collation name>`.
    pub table: TableName,
    /// What it names [ISO/IEC 9075:1992 §11.36].
    pub object: PrivilegeObject,
    /// [ISO/IEC 9075-2:2023 §12.3] Of a routine named by FUNCTION or
    /// ROUTINE, its `<data type list>`, if written.
    pub parameters: Option<Vec<TypeName>>,
    /// The `<grantee>`s. Each is an `<authorization identifier>`, or none for PUBLIC.
    pub grantees: Vec<Option<String>>,
    /// WITH GRANT OPTION was written.
    pub grant_option: bool,
    /// [ISO/IEC 9075-2:2023 §12.2] WITH HIERARCHY OPTION was written, of
    /// SELECT on a table of a structured type \[SR3\].
    pub hierarchy_option: bool,
    /// [ISO/IEC 9075-2:2023 §12.2 SR4] GRANTED BY's `<grantor>`, if written.
    pub grantor: Option<Grantor>,
    /// [ISO/IEC 9075-2:2023 §12.3] The `<privilege method list>` of an
    /// `Action::SelectMethods`, in order.
    pub methods: Vec<RoutineDesignator>,
    /// [ISO/IEC 9075-2:2023 §10.6] Of a method named by a `<specific
    /// routine designator>`, FOR `<schema-resolved user-defined type name>`.
    pub udt: Option<TableName>,
}

/// [X3.135-1986 §6.6] `<action>` ::= SELECT | INSERT | DELETE | UPDATE
/// \[(`<grant column list>`)\]; [ISO/IEC 9075:1992 §10.3] INSERT and
/// REFERENCES of a `<privilege column list>`, and USAGE.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// SELECT.
    Select,
    /// INSERT, on the columns of the `<privilege column list>`, or on
    /// every column if none is written [ISO/IEC 9075:1992 §10.3 GR4].
    Insert(Option<Vec<String>>),
    /// DELETE.
    Delete,
    /// UPDATE, on the columns of the `<grant column list>`, or on every
    /// column if none is written [X3.135-1986 §6.6 SR2].
    Update(Option<Vec<String>>),
    /// \[EXTENSION\] [ISO/IEC 9075:1992 §10.3] REFERENCES, on the columns
    /// listed, or on every column if none is.
    References(Option<Vec<String>>),
    /// [ISO/IEC 9075:1992 §10.3] USAGE, of a domain.
    Usage,
    /// [ISO/IEC 9075-2:2023 §12.3] EXECUTE, of a routine.
    Execute,
    /// \[EXTENSION\] DEBUG, of a routine. Another session may debug its
    /// executions (RULES.md D1000).
    Debug,
    /// [ISO/IEC 9075-2:2023 §12.3] UNDER, of a structured type.
    Under,
    /// [ISO/IEC 9075-2:2023 §12.3] TRIGGER (Feature T217), of a table.
    Trigger,
    /// [ISO/IEC 9075-2:2023 §12.3] SELECT ( `<privilege method list>` ), of
    /// a table of a structured type. The methods are the statement's
    /// `methods` \[SR6\].
    SelectMethods,
}

/// \[EXTENSION\] RULES.md D3030 `<schema object kind>` ::= TABLES | VIEWS |
/// SEQUENCES, the objects of a schema a `<schema object set>` names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SchemaObjects {
    /// TABLES, its base tables.
    Tables,
    /// VIEWS, its views.
    Views,
    /// SEQUENCES, its sequence generators.
    Sequences,
}

/// \[EXTENSION\] RULES.md D3030, D3250 The schemas whose objects a
/// `<schema object set>` names, `<schema scope>` ::= SCHEMA `<schema name>`
/// | ALL SCHEMAS | SCHEMAS OWNED BY `<authorization identifier>`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SchemaScope {
    /// SCHEMA `<schema name>`, the `<unqualified schema name>`.
    Schema(String),
    /// ALL SCHEMAS, every schema, those created later too.
    All,
    /// SCHEMAS OWNED BY the `<authorization identifier>`, every schema it
    /// owns, those created later too.
    OwnedBy(String),
}

impl SchemaScope {
    /// The schema it names, if it names one.
    pub fn schema(&self) -> Option<&str> {
        match self {
            SchemaScope::Schema(s) => Some(s),
            SchemaScope::All | SchemaScope::OwnedBy(_) => None,
        }
    }
}

/// \[EXTENSION\] RULES.md D3030 `<schema object set>` ::= { ALL | FUTURE }
/// `<schema object kind>` IN `<schema scope>`.
#[derive(Debug, Clone)]
pub struct ObjectSet {
    /// FUTURE was written, the objects created in the schemas from now on;
    /// else ALL, those they hold now.
    pub future: bool,
    /// The `<schema object kind>`.
    pub kind: SchemaObjects,
    /// The `<catalog name>` of the `<schema name>`, if written.
    pub catalog: Option<String>,
    /// The schemas whose objects it names.
    pub scope: SchemaScope,
    /// Where the `<schema scope>` begins.
    pub at: usize,
}

/// \[EXTENSION\] RULES.md D3030 `<schema privilege statement>`, GRANT or
/// REVOKE of privileges ON a `<schema object set>`. Its statement's object
/// name is the schema's alone, whose identifier each object of the set
/// takes in turn, and its object is a table or a sequence generator.
#[derive(Debug, Clone)]
pub enum SchemaPrivileges {
    /// GRANT ... ON `<schema object set>` TO ...
    Grant(ObjectSet, PrivilegeDefinition),
    /// REVOKE ... ON `<schema object set>` FROM ...
    Revoke(ObjectSet, RevokeStatement),
}

impl SchemaPrivileges {
    /// Its `<schema object set>`.
    pub fn set(&self) -> &ObjectSet {
        match self {
            SchemaPrivileges::Grant(set, _) | SchemaPrivileges::Revoke(set, _) => set,
        }
    }
}
