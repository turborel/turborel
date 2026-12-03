//! \[DESIGN\] (RULES.md D1509) A function the binder made for one call,
//! written as what made it, and made again of that by the member as the
//! binder made it (`functions::PerCall`). It is written where a function's
//! name is, as a name of no characters, which names no function of a
//! registry, then a tag and its fields.
//!
//! ```text
//! 0 JSON query operator: path text (str), instant (i64), displacement (i16),
//!                        PASSING arguments (count u32, each a name (str) and
//!                        FORMAT JSON u8), operation
//!     operation 0 JSON_EXISTS: ON ERROR u8 (0 TRUE, 1 FALSE, 2 UNKNOWN, 3 ERROR)
//!     operation 1 JSON_VALUE:  RETURNING type, ON EMPTY u8, ON ERROR u8
//!                              (0 ERROR, 1 NULL, 2 DEFAULT)
//!     operation 2 JSON_QUERY:  RETURNING type, wrapper u8 (0 WITHOUT,
//!                              1 CONDITIONAL, 2 UNCONDITIONAL), quotes u8
//!                              (0 KEEP, 1 OMIT), ON EMPTY u8, ON ERROR u8
//!                              (0 ERROR, 1 NULL, 2 EMPTY ARRAY, 3 EMPTY OBJECT)
//! 1 XMLEXISTS:           query
//! 2 XMLQUERY:            query, BY VALUE u8, NULL ON EMPTY u8
//!     query: text (str), namespaces (count u32, each a prefix (str) and a
//!            URI (str)), default namespace (u8 0 none, or 1 then a str),
//!            variables (count u32, each a name (str)), context item u8,
//!            one node u8, current dateTime (days i64, microseconds i64,
//!            zone u8 0 none or 1 then i16), implicit timezone (i16)
//! ```
//!
//! A JSON path is parsed again in the instant and displacement it was
//! parsed in, so its datetime templates and its datetime() read the same.
//! An XQuery query is compiled again of its text, the namespaces in scope,
//! the variables' names and the database's built-in functions and
//! collations, and evaluated at the statement's current dateTime and
//! implicit timezone. A query that validates, imports a schema or a
//! module, or was statically typed, and any query of a database where a
//! function was registered beside the built-in ones, keeps the part home,
//! as its meaning may depend on what a part does not carry. A member that
//! cannot parse or compile what it reads declines the part.

use std::sync::Arc;

use super::plan::{Reading, Writer, flag, position};
use crate::bytes::{Put, Reader};
use crate::error::Result;
use crate::functions::{Evaluation, JsonCall, JsonOperation, PerCall, ScalarRef, ValueSlot, XmlExistsOf, XmlQueryOf, XmlSource};
use crate::json::{ExistsBehavior, QueryBehavior, Quotes, Wrapper, parse_path};
use crate::value::datetime::{Clocked, Now};
use crate::value::types::tags::data_type;
use crate::xml::{Moment, Shape};
use crate::xquery::{Environment, Passed, Query};

const JSON: u8 = 0;
const XML_EXISTS: u8 = 1;
const XML_QUERY: u8 = 2;

const EXISTS: u8 = 0;
const VALUE: u8 = 1;
const QUERY: u8 = 2;

impl Writer<'_> {
    /// Writes the function `call` made of, after its name of no
    /// characters. None if what made it is not all carried.
    pub(super) fn per_call(&mut self, call: &PerCall<'_>) -> Option<()> {
        self.out.put_str("");
        match call {
            PerCall::Json(f) => {
                self.out.put_u8(JSON);
                self.json(f)
            }
            PerCall::XmlExists(evaluation) => {
                self.out.put_u8(XML_EXISTS);
                self.query(evaluation)
            }
            PerCall::XmlQuery(f) => {
                self.out.put_u8(XML_QUERY);
                self.query(&f.evaluation)?;
                self.flag(f.by_value);
                self.flag(f.null_on_empty);
                Some(())
            }
        }
    }

    /// Writes a JSON query operator's call.
    fn json(&mut self, f: &JsonCall) -> Option<()> {
        let (text, path, passing, operation) = f.made_of();
        self.out.put_str(text);
        put_i64(self.out, path.now.utc);
        put_i16(self.out, path.now.zone);
        self.count(passing.len())?;
        for (name, format_json) in passing {
            self.out.put_str(name);
            self.flag(*format_json);
        }
        match operation {
            JsonOperation::Exists(on_error) => {
                self.out.put_u8(EXISTS);
                self.out.put_u8(exists_tag(*on_error));
            }
            JsonOperation::Value { returning, on_empty, on_error } => {
                self.out.put_u8(VALUE);
                self.data_type(returning)?;
                self.out.put_u8(slot_tag(*on_empty));
                self.out.put_u8(slot_tag(*on_error));
            }
            JsonOperation::Query { returning, wrapper, quotes, on_empty, on_error } => {
                self.out.put_u8(QUERY);
                self.data_type(returning)?;
                self.out.put_u8(wrapper_tag(*wrapper));
                self.out.put_u8(u8::from(matches!(quotes, Quotes::Omit)));
                self.out.put_u8(behavior_tag(*on_empty));
                self.out.put_u8(behavior_tag(*on_error));
            }
        }
        Some(())
    }

    /// Writes an XQuery query's evaluation. None if it was compiled of no
    /// source, or depends on what a part does not carry.
    fn query(&mut self, evaluation: &Evaluation) -> Option<()> {
        let source = evaluation.source.as_deref()?;
        if !carried(source, &evaluation.query, self.db.xquery_functions.built_in_alone())
            || !matches!(evaluation.now.shape, Shape::DateTime)
        {
            return None;
        }
        self.out.put_str(&source.text);
        self.count(source.namespaces.len())?;
        for (prefix, uri) in &source.namespaces {
            self.out.put_str(prefix);
            self.out.put_str(uri);
        }
        self.flag(source.default_element.is_some());
        if let Some(uri) = &source.default_element {
            self.out.put_str(uri);
        }
        self.count(source.variables.len())?;
        for name in &source.variables {
            self.out.put_str(name);
        }
        self.flag(evaluation.context);
        self.flag(evaluation.one_node);
        put_i64(self.out, evaluation.now.days);
        put_i64(self.out, evaluation.now.micros);
        self.flag(evaluation.now.zone.is_some());
        if let Some(zone) = evaluation.now.zone {
            put_i16(self.out, zone);
        }
        put_i16(self.out, evaluation.timezone);
        Some(())
    }
}

/// Whether a query compiled of `source` means on a member what it means
/// here: it was not statically typed, validates nothing, imports no schema
/// and no module, and the library it was compiled with held the built-in
/// functions alone.
fn carried(source: &XmlSource, query: &Query, built_in_alone: bool) -> bool {
    !source.static_typing && self_contained(query) && built_in_alone
}

/// Whether `query` reads nothing beyond its own text: it validates
/// nothing and imports no schema and no module.
fn self_contained(query: &Query) -> bool {
    !query.validates() && query.imports().is_empty() && query.modules().is_empty()
}

impl Reading<'_> {
    /// The function `r` holds what made next, made again as the binder
    /// made it.
    ///
    /// # Errors
    ///
    /// As `fragment::decode`, of a tag not known, and as parsing the path
    /// or compiling the query fails.
    pub(super) fn per_call(&self, r: &mut Reader<'_>) -> Result<ScalarRef> {
        let f: Arc<dyn crate::functions::ScalarFunction> = match r.u8()? {
            JSON => Arc::new(json(r)?),
            XML_EXISTS => Arc::new(XmlExistsOf(self.query(r)?)),
            XML_QUERY => {
                let evaluation = self.query(r)?;
                Arc::new(XmlQueryOf { evaluation, by_value: flag(r)?, null_on_empty: flag(r)? })
            }
            other => return Err(r.corrupt(&format!("no function made for a call has tag {other}"))),
        };
        Ok(ScalarRef(f))
    }

    /// An XQuery query's evaluation, compiled again.
    fn query(&self, r: &mut Reader<'_>) -> Result<Evaluation> {
        let text = r.str()?;
        let mut namespaces = Vec::new();
        for _ in 0..r.u32()? {
            namespaces.push((r.str()?, r.str()?));
        }
        let default_element = if flag(r)? { Some(r.str()?) } else { None };
        let mut variables = Vec::new();
        for _ in 0..r.u32()? {
            variables.push(r.str()?);
        }
        let (context, one_node) = (flag(r)?, flag(r)?);
        let (days, micros) = (i64_of(r)?, i64_of(r)?);
        let zone = if flag(r)? { Some(i16_of(r)?) } else { None };
        let timezone = i16_of(r)?;
        let source = XmlSource { text, namespaces, default_element, variables, static_typing: false };
        let env = Environment {
            namespaces: source.namespaces.clone(),
            default_element: source.default_element.clone(),
            variables: source.variables.clone(),
            library: &self.db.xquery_functions,
            collations: &self.db.collations,
            schemas: Vec::new(),
            importable: Vec::new(),
            modules: Vec::new(),
            linked: Vec::new(),
            static_typing: false,
            passed: Passed::default(),
        };
        let query = Query::compile(&source.text, &env)?;
        if !carried(&source, &query, true) {
            return Err(r.corrupt("a query a part carries reads what it does not carry"));
        }
        let now = Moment { shape: Shape::DateTime, days, micros, zone };
        Ok(Evaluation { query: Arc::new(query), context, one_node, now, timezone, source: Some(Arc::new(source)) })
    }
}

/// A JSON query operator's call, its path parsed again.
fn json(r: &mut Reader<'_>) -> Result<JsonCall> {
    let text = r.str()?;
    let now = Now { utc: i64_of(r)?, zone: i16_of(r)? };
    let mut passing = Vec::new();
    for _ in 0..position(r)? {
        passing.push((r.str()?, flag(r)?));
    }
    let operation = match r.u8()? {
        EXISTS => JsonOperation::Exists(exists_of(r)?),
        VALUE => JsonOperation::Value { returning: data_type(r)?, on_empty: slot_of(r)?, on_error: slot_of(r)? },
        QUERY => JsonOperation::Query {
            returning: data_type(r)?,
            wrapper: wrapper_of(r)?,
            quotes: if flag(r)? { Quotes::Omit } else { Quotes::Keep },
            on_empty: behavior_of(r)?,
            on_error: behavior_of(r)?,
        },
        other => return Err(r.corrupt(&format!("no SQL/JSON query operator has tag {other}"))),
    };
    let path = parse_path(&text, Clocked::from(now))?;
    let names: Vec<&str> = passing.iter().map(|(name, _)| name.as_str()).collect();
    path.check_variables(&names)?;
    Ok(JsonCall::new(&text, path, passing, operation))
}

/// Writes `v`'s eight octets.
fn put_i64(out: &mut Vec<u8>, v: i64) {
    out.put_u64(u64::from_be_bytes(v.to_be_bytes()));
}

/// Writes `v`'s two octets, no length before them.
fn put_i16(out: &mut Vec<u8>, v: i16) {
    out.extend_from_slice(&v.to_be_bytes());
}

/// The i64 `r` holds next.
fn i64_of(r: &mut Reader<'_>) -> Result<i64> {
    Ok(i64::from_be_bytes(r.u64()?.to_be_bytes()))
}

/// The i16 `r` holds next.
fn i16_of(r: &mut Reader<'_>) -> Result<i16> {
    let bytes = r.take(2)?;
    let pair: [u8; 2] = bytes.try_into().map_err(|_| r.corrupt("a displacement is not two octets"))?;
    Ok(i16::from_be_bytes(pair))
}

/// The tag of a JSON_EXISTS ON ERROR.
fn exists_tag(b: ExistsBehavior) -> u8 {
    match b {
        ExistsBehavior::True => 0,
        ExistsBehavior::False => 1,
        ExistsBehavior::Unknown => 2,
        ExistsBehavior::Error => 3,
    }
}

/// The JSON_EXISTS ON ERROR `r` holds next.
fn exists_of(r: &mut Reader<'_>) -> Result<ExistsBehavior> {
    Ok(match r.u8()? {
        0 => ExistsBehavior::True,
        1 => ExistsBehavior::False,
        2 => ExistsBehavior::Unknown,
        3 => ExistsBehavior::Error,
        other => return Err(r.corrupt(&format!("no JSON_EXISTS ON ERROR has tag {other}"))),
    })
}

/// The tag of a JSON_VALUE ON EMPTY or ON ERROR.
fn slot_tag(slot: ValueSlot) -> u8 {
    match slot {
        ValueSlot::Error => 0,
        ValueSlot::Null => 1,
        ValueSlot::Default => 2,
    }
}

/// The JSON_VALUE ON EMPTY or ON ERROR `r` holds next.
fn slot_of(r: &mut Reader<'_>) -> Result<ValueSlot> {
    Ok(match r.u8()? {
        0 => ValueSlot::Error,
        1 => ValueSlot::Null,
        2 => ValueSlot::Default,
        other => return Err(r.corrupt(&format!("no JSON_VALUE behavior has tag {other}"))),
    })
}

/// The tag of a JSON_QUERY wrapper behavior.
fn wrapper_tag(wrapper: Wrapper) -> u8 {
    match wrapper {
        Wrapper::Without => 0,
        Wrapper::Conditional => 1,
        Wrapper::Unconditional => 2,
    }
}

/// The JSON_QUERY wrapper behavior `r` holds next.
fn wrapper_of(r: &mut Reader<'_>) -> Result<Wrapper> {
    Ok(match r.u8()? {
        0 => Wrapper::Without,
        1 => Wrapper::Conditional,
        2 => Wrapper::Unconditional,
        other => return Err(r.corrupt(&format!("no JSON_QUERY wrapper behavior has tag {other}"))),
    })
}

/// The tag of a JSON_QUERY ON EMPTY or ON ERROR.
fn behavior_tag(behavior: QueryBehavior) -> u8 {
    match behavior {
        QueryBehavior::Error => 0,
        QueryBehavior::Null => 1,
        QueryBehavior::EmptyArray => 2,
        QueryBehavior::EmptyObject => 3,
    }
}

/// The JSON_QUERY ON EMPTY or ON ERROR `r` holds next.
fn behavior_of(r: &mut Reader<'_>) -> Result<QueryBehavior> {
    Ok(match r.u8()? {
        0 => QueryBehavior::Error,
        1 => QueryBehavior::Null,
        2 => QueryBehavior::EmptyArray,
        3 => QueryBehavior::EmptyObject,
        other => return Err(r.corrupt(&format!("no JSON_QUERY behavior has tag {other}"))),
    })
}

// Unit tests of each function made for a call written and made again, of
// what keeps its part home, and of malformed bytes refused (RULES.md
// R-TEST-1, R-TEST-2, R-TEST-8).
#[cfg(test)]
mod tests;
