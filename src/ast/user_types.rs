//! [ISO/IEC 9075-2:2023 §11.51] `<user-defined type definition>`, as
//! written. It holds the options a distinct type takes, and those it refuses read
//! so a Syntax Rule refuses them (RULES.md D69).

use super::{AttributeDefinition, MethodSpecification, RefRepresentation, TableName, TypeName};

/// [ISO/IEC 9075-2:2023 §11.51] `<user-defined type definition>` ::=
/// CREATE TYPE `<schema-resolved user-defined type name>` \[`<subtype
/// clause>`\] \[AS `<representation>`\] \[`<user-defined type option
/// list>`\] \[`<method specification list>`\].
#[derive(Debug, Clone)]
pub struct TypeDefinition {
    /// The `<schema-resolved user-defined type name>`.
    pub name: TableName,
    /// UNDER `<supertype name>`, if written.
    pub under: Option<TableName>,
    /// AS `<representation>`. It is a `<predefined type>` or a `<collection
    /// type>`, if written.
    pub representation: Option<TypeName>,
    /// AS `<member list>`. It holds a structured type's attributes, if written.
    pub members: Option<Vec<AttributeDefinition>>,
    /// The `<method specification>`s, in order.
    pub methods: Vec<MethodSpecification>,
    /// The `<user-defined type option>`s, in order, each where it begins.
    pub options: Vec<(TypeOption, usize)>,
}

/// [ISO/IEC 9075-2:2023 §11.51] `<user-defined type option>`.
#[derive(Debug, Clone)]
pub enum TypeOption {
    /// `<instantiable clause>`. It is INSTANTIABLE, or NOT INSTANTIABLE (false).
    Instantiable(bool),
    /// `<finality>`. It is FINAL, or NOT FINAL (false).
    Final(bool),
    /// `<reference type specification>`. It is REF USING, REF FROM or REF IS
    /// SYSTEM GENERATED.
    Reference(RefRepresentation),
    /// `<cast to ref>`. It is CAST (SOURCE AS REF) WITH its `<identifier>`.
    CastToRef(String),
    /// `<cast to type>`. It is CAST (REF AS SOURCE) WITH its `<identifier>`.
    CastToType(String),
    /// `<cast to distinct>`. It is CAST (SOURCE AS DISTINCT) WITH its
    /// `<identifier>`.
    CastToDistinct(String),
    /// `<cast to source>`. It is CAST (DISTINCT AS SOURCE) WITH its
    /// `<identifier>`.
    CastToSource(String),
}

impl TypeOption {
    /// The option's kind, as SR4 counts each once.
    pub fn kind(&self) -> &'static str {
        match self {
            TypeOption::Instantiable(_) => "<instantiable clause>",
            TypeOption::Final(_) => "<finality>",
            TypeOption::Reference(_) => "<reference type specification>",
            TypeOption::CastToRef(_) => "<cast to ref>",
            TypeOption::CastToType(_) => "<cast to type>",
            TypeOption::CastToDistinct(_) => "<cast to distinct>",
            TypeOption::CastToSource(_) => "<cast to source>",
        }
    }
}
