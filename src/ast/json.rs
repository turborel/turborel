//! Abstract syntax of the SQL/JSON query operators [ISO/IEC 9075-2:2023
//! §4.48.4]. They are JSON_VALUE [§6.28] and JSON_QUERY [§6.35], each a
//! `JsonExpression::Query` of a `ValueExpression::Json`, and JSON_EXISTS [§8.23], a
//! `Predicate::JsonExists`. The `<JSON API common syntax>` they share
//! [§10.14] is here too, with its `<JSON input expression>`s [§10.12].
//!
//! A clause not written is none here; the binder applies the Syntax Rules
//! that make one implicit. The constructors and IS JSON are in
//! `ast/json/construct.rs`.

mod construct;
mod typed;

pub use construct::{IsJson, JsonAggregate, JsonConstructor, JsonMember, JsonOutput};
pub use typed::JsonTyped;

use super::{Subquery, TypeName, ValueExpression};
use crate::json::{ExistsBehavior, QueryBehavior, Quotes, Wrapper};

/// [§10.12, §10.13] `<JSON representation>`. It is JSON, of the encoding
/// written after ENCODING, if one is. \[DESIGN\] No `<implementation-defined
/// JSON representation option>` is defined, so FORMAT is followed by JSON.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JsonFormat {
    /// The UTF8, UTF16 or UTF32 of ENCODING, if written.
    pub encoding: Option<&'static str>,
}

/// [§10.12] `<JSON input expression>` ::= `<value expression>` \[`<JSON
/// input clause>`\].
#[derive(Debug, Clone)]
pub struct JsonInput {
    /// The `<value expression>`.
    pub value: ValueExpression,
    /// The `<JSON input clause>`, FORMAT `<JSON representation>`, if
    /// written.
    pub format: Option<JsonFormat>,
}

/// [§10.14] `<JSON argument>` ::= `<JSON input expression>` AS
/// `<identifier>`.
#[derive(Debug, Clone)]
pub struct JsonArgument {
    /// The `<JSON input expression>`.
    pub input: JsonInput,
    /// The `<identifier>`'s value. It is a `<regular identifier>` in upper
    /// case, or the body of a `<delimited identifier>`.
    pub name: String,
    /// Where the `<identifier>` is written.
    pub at: usize,
}

/// [§10.14] `<JSON API common syntax>` ::= `<JSON context item>` ,
/// `<JSON path specification>` \[`<JSON passing clause>`\]. \[SR2a\] AS
/// `<JSON table path name>` is JSON_TABLE's alone, refused as read.
#[derive(Debug, Clone)]
pub struct JsonCommon {
    /// The `<JSON context item>`, a `<JSON input expression>`.
    pub context: JsonInput,
    /// The value of the `<JSON path specification>`, a `<character
    /// string literal>`. It is the path expression's text.
    pub path: String,
    /// Where the `<JSON path specification>` is written.
    pub path_at: usize,
    /// The `<JSON argument>`s of the `<JSON passing clause>`, in order;
    /// none without one.
    pub passing: Vec<JsonArgument>,
}

/// [§6.28] A `<JSON value empty behavior>` or `<JSON value error
/// behavior>`.
#[derive(Debug, Clone)]
pub enum JsonValueBehavior {
    /// ERROR.
    Error,
    /// NULL.
    Null,
    /// DEFAULT `<value expression>`.
    Default(Box<ValueExpression>),
}

/// What follows the `<JSON API common syntax>` of an SQL/JSON query
/// operator, as written.
#[derive(Debug, Clone)]
pub enum JsonClauses {
    /// [§8.23] Of JSON_EXISTS, its `<JSON exists error behavior>`.
    Exists {
        /// The behavior ON ERROR.
        on_error: Option<ExistsBehavior>,
    },
    /// [§6.28] JSON_VALUE.
    Value {
        /// The `<data type>` of the `<JSON returning clause>`.
        returning: Option<TypeName>,
        /// The behavior ON EMPTY.
        on_empty: Option<JsonValueBehavior>,
        /// The behavior ON ERROR.
        on_error: Option<JsonValueBehavior>,
    },
    /// [§6.35] JSON_QUERY.
    Query {
        /// The `<JSON output clause>`. It holds its `<data type>` and
        /// `<JSON representation>`, if FORMAT is written.
        returning: Option<(TypeName, Option<JsonFormat>)>,
        /// The `<JSON query wrapper behavior>`, WITH without CONDITIONAL
        /// or UNCONDITIONAL read as UNCONDITIONAL \[SR7\].
        wrapper: Option<Wrapper>,
        /// The `<JSON query quotes behavior>`.
        quotes: Option<Quotes>,
        /// The behavior ON EMPTY.
        on_empty: Option<QueryBehavior>,
        /// The behavior ON ERROR.
        on_error: Option<QueryBehavior>,
    },
}

/// An SQL/JSON query operator. It is JSON_EXISTS, JSON_VALUE or JSON_QUERY.
#[derive(Debug, Clone)]
pub struct JsonOperator {
    /// The `<JSON API common syntax>`.
    pub common: JsonCommon,
    /// The operator, and its clauses.
    pub clauses: JsonClauses,
}

impl JsonOperator {
    /// Calls `f` with each value expression of it. These are the context
    /// item's, the arguments' in order, and a DEFAULT's of ON EMPTY, then
    /// of ON ERROR.
    pub fn for_each_child<'a>(&'a self, f: &mut dyn FnMut(&'a ValueExpression)) {
        f(&self.common.context.value);
        self.common.passing.iter().for_each(|argument| f(&argument.input.value));
        if let JsonClauses::Value { on_empty, on_error, .. } = &self.clauses {
            for behavior in [on_empty, on_error].into_iter().flatten() {
                if let JsonValueBehavior::Default(value) = behavior {
                    f(value);
                }
            }
        }
    }
}

/// An SQL/JSON function that is a value. It is JSON_VALUE or JSON_QUERY, or
/// a constructor, JSON_OBJECT or JSON_ARRAY.
#[derive(Debug, Clone)]
pub enum JsonExpression {
    /// JSON_VALUE or JSON_QUERY.
    Query(Box<JsonOperator>),
    /// JSON_OBJECT or JSON_ARRAY [§6.34].
    Constructor(JsonConstructor),
    /// [§6.36 to §6.41] A function of the JSON type, or the simplified
    /// accessor (`ast/json/typed.rs`).
    Typed(JsonTyped),
}

impl JsonExpression {
    /// Calls `f` with each value expression of it, as its kind's
    /// `for_each_child` does.
    pub fn for_each_child<'a>(&'a self, f: &mut dyn FnMut(&'a ValueExpression)) {
        match self {
            JsonExpression::Query(j) => j.for_each_child(f),
            JsonExpression::Constructor(c) => c.for_each_child(f),
            JsonExpression::Typed(t) => t.for_each_child(f),
        }
    }

    /// The `<query expression>` of a JSON_ARRAY by query, if it is one.
    pub fn subquery(&self) -> Option<&Subquery> {
        match self {
            JsonExpression::Constructor(JsonConstructor::ArrayQuery { query, .. }) => Some(query),
            JsonExpression::Query(_)
            | JsonExpression::Typed(_)
            | JsonExpression::Constructor(JsonConstructor::Object { .. } | JsonConstructor::Array { .. }) => None,
        }
    }
}
