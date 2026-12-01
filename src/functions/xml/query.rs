//! The functions of the SQL/XML operators that evaluate XQuery [ISO/IEC
//! 9075-14:2006 draft §6.18, §7.1, §8.4]. XMLQUERY and XMLEXISTS each hold
//! a query compiled as the statement is bound, evaluated of each row's
//! context item and variables. XMLTABLE gives the rows its row pattern
//! gives, each column of its own query, as an array of rows.
//!
//! \[DESIGN\] RULES.md D44, D106. Each is `in_statement`, so an evaluation
//! looks whether its statement was canceled as it goes.

use std::sync::Arc;

use super::super::{ScalarFunction, ScalarRef};
use crate::error::{Code, Result, SqlError, SqlState};
use crate::exec::{NoSubqueries, Subqueries, eval};
use crate::logical::Expr;
use crate::value::xml::XmlValue;
use crate::value::{DataType, Decimal, Value};
use crate::xml::{Item, Moment, Sequence, decode, document, encode};
use crate::xquery::{Input, Query, Reduction};

/// What evaluates a query, as XMLQUERY gives its arguments.
#[derive(Debug, Clone)]
pub struct Evaluation {
    /// The query.
    pub query: Arc<Query>,
    /// Whether the first argument is the context item.
    pub context: bool,
    /// Whether the context item is a value of one node, of XML(DOCUMENT)
    /// or XML(CONTENT) [§4.2.2]. Only of such a value may a query reduced
    /// to an XML index's lookup (`XmlFilter`) raise no error, or be the
    /// index's own test.
    pub one_node: bool,
    /// The statement's current dateTime [XQuery Appendix C.2].
    pub now: Moment,
    /// Its implicit timezone, in minutes east of UTC.
    pub timezone: i16,
    /// What the query was compiled of, if the binder compiled it of a
    /// call's text (RULES.md D1509).
    pub source: Option<Arc<XmlSource>>,
}

/// \[DESIGN\] (RULES.md D1509) What a query was compiled of in the
/// statement, so a member of a replica group compiles it again alike. The
/// rest of its static context is the database's: its functions, its
/// collations, and the XML Schemas and XQuery modules registered, which a
/// query that reads none does not depend on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XmlSource {
    /// The query as written.
    pub text: String,
    /// The prefixes the namespace declarations in scope bind, each to its
    /// URI, the innermost last [§10.20 SR2d i].
    pub namespaces: Vec<(String, String)>,
    /// The default namespace a declaration in scope sets, the zero-length
    /// string of NO DEFAULT, none of none [§10.20 SR2d ii].
    pub default_element: Option<String>,
    /// The names of the variables passed, in order [§6.18 SR5a].
    pub variables: Vec<String>,
    /// Whether it was statically typed [§6.18 SR6].
    pub static_typing: bool,
}

/// The error of a context item of more than one item [§6.18 GR1a ii 2 B
/// III], SQLSTATE 2200V.
fn invalid_context_item() -> SqlError {
    SqlError::new(Code::Data, "[ISO/IEC 9075-14:2006 draft §6.18 GR1a ii 2 B III] the context item passed is more than one XQuery item")
        .with_state(SqlState::INVALID_XQUERY_CONTEXT_ITEM)
}

/// The sequence of the XML value `v`. It is the empty sequence of the null
/// value [§6.18 GR1b i 1].
fn sequence_of(v: &Value) -> Result<Sequence> {
    if let Value::Xml(x) = v {
        return Ok((*x.sequence()?).clone());
    }
    if v.is_null() {
        return Ok(Sequence::default());
    }
    Err(SqlError::new(Code::Api, format!("[DESIGN] an XQuery evaluation was passed {v}, not an XML value")))
}

impl Evaluation {
    /// The value of the query of `args` [§6.18 GR1, GR2]. It is none, the
    /// null value, if the context item passed is null \[GR1a ii 1\]. An
    /// empty context item passes none, and one of more than one item is
    /// SQLSTATE 2200V \[GR1a ii 2 B\]. A null variable's value is the empty
    /// sequence \[GR1b\].
    ///
    /// # Errors
    ///
    /// SQLSTATE 2200V of a context item of more than one item. The query's
    /// errors, as SQLSTATE 10000 \[GR3\]. SQLCODE -920 if the statement is
    /// canceled.
    pub fn evaluate(&self, args: &[Value], statement: &dyn Subqueries) -> Result<Option<Sequence>> {
        let (context_item, variables) = match (self.context, args.split_first()) {
            (true, Some((first, rest))) => {
                if first.is_null() {
                    return Ok(None);
                }
                let mut items = sequence_of(first)?.into_items();
                if items.len() > 1 {
                    return Err(invalid_context_item());
                }
                (items.pop(), rest)
            }
            (true, None) | (false, _) => (None, args),
        };
        let variables = variables.iter().map(sequence_of).collect::<Result<Vec<_>>>()?;
        self.with(context_item, variables, statement).map(Some)
    }

    /// The value of the query of the context item `item` and `variables`.
    fn with(&self, context_item: Option<Item>, variables: Vec<Sequence>, statement: &dyn Subqueries) -> Result<Sequence> {
        let interrupted = || statement.interrupted();
        self.query.evaluate(Input { context_item, variables, now: self.now, timezone: self.timezone, interrupted: &interrupted })
    }
}

/// `sequence` as an XML value. Of BY VALUE it is a copy [§10.18].
fn passed(sequence: Sequence, by_value: bool) -> Result<Value> {
    let value = if by_value { decode(&encode(&sequence))? } else { sequence };
    Ok(Value::Xml(XmlValue::of(value)))
}

/// [§6.18] XMLQUERY RETURNING SEQUENCE. It gives its query's value, or the
/// null value of the empty sequence if NULL ON EMPTY \[GR4a\]. It gives a
/// copy if its returning mechanism is BY VALUE \[GR4b ii\].
#[derive(Debug)]
pub struct XmlQueryOf {
    /// What evaluates the query.
    pub evaluation: Evaluation,
    /// Whether the returning mechanism is BY VALUE.
    pub by_value: bool,
    /// Whether NULL ON EMPTY is written.
    pub null_on_empty: bool,
}

impl ScalarFunction for XmlQueryOf {
    fn name(&self) -> &'static str {
        "XMLQUERY"
    }

    fn per_call(&self) -> Option<super::super::PerCall<'_>> {
        Some(super::super::PerCall::XmlQuery(self))
    }

    fn return_type(&self, _: &[DataType]) -> Result<DataType> {
        Ok(DataType::Xml(crate::value::xml::XmlType::Sequence))
    }

    fn call(&self, args: &[Value]) -> Result<Value> {
        self.call_in_statement(args, &NoSubqueries)
    }

    fn in_statement(&self) -> bool {
        true
    }

    fn call_in_statement(&self, args: &[Value], statement: &dyn Subqueries) -> Result<Value> {
        let Some(sequence) = self.evaluation.evaluate(args, statement)? else { return Ok(Value::Null) };
        if sequence.items().is_empty() && self.null_on_empty {
            return Ok(Value::Null);
        }
        passed(sequence, self.by_value)
    }

    fn xml_filter(&self) -> Option<XmlFilter> {
        reduction_of(&self.evaluation).filter(|_| self.null_on_empty).map(XmlFilter::NullOfEmpty)
    }
}

/// \[EXTENSION\] RULES.md D106. What a function's value says of whether a
/// query's value is empty, its context item the function's first
/// argument. The query is reduced to an XML index's lookup
/// (`ScalarFunction::xml_filter`).
#[derive(Debug, Clone)]
pub enum XmlFilter {
    /// False or null exactly when the query's value is empty, or its
    /// context item null, as XMLEXISTS is [§8.4 GR2].
    Exists(Reduction),
    /// As `Exists`, a filter the planner adds where it is implied, which no
    /// row is checked by. It is XMLTABLE's row pattern (`XmlRowsOf`).
    Implied(Reduction),
    /// Null exactly when the query's value is empty, or its context item
    /// null, as XMLQUERY NULL ON EMPTY is [§6.18 GR4a].
    NullOfEmpty(Reduction),
    /// No row exactly when the query's value is empty, or its context item
    /// null, as of XMLTABLE [§7.1 SR4h]. It holds the row pattern as an
    /// implied filter of the rows it is of.
    NoRows(Reduction, ScalarRef),
    /// Null exactly when its one argument is, as XMLDOCUMENT is.
    KeepsNull,
    /// A copy of its one argument, null of null, as an XML value passed BY
    /// VALUE is [§10.18].
    Copy,
}

/// The reduction of `evaluation`'s query, of a context item passed. Of
/// one of XML(SEQUENCE), whose value may be no one document node, the
/// query may raise an error of it as its context item [§6.18 GR1a ii 2
/// B III], or start from no document. So the reduction may raise, and is
/// not exact. An index gives each row of such a value, which the query
/// checks (RULES.md D106).
fn reduction_of(evaluation: &Evaluation) -> Option<Reduction> {
    let reduction = evaluation.context.then(|| evaluation.query.reduced()).flatten()?;
    Some(if evaluation.one_node { reduction } else { Reduction { raise_free: false, exact: false, ..reduction } })
}

/// The value of XMLEXISTS of `evaluation` and `args` [§8.4 GR2].
fn exists(evaluation: &Evaluation, args: &[Value], statement: &dyn Subqueries) -> Result<Value> {
    Ok(match evaluation.evaluate(args, statement)? {
        Some(sequence) => Value::Bool(!sequence.items().is_empty()),
        None => Value::Null,
    })
}

/// [§8.4] XMLEXISTS. It is Unknown if the context item passed is null,
/// False if its query's value is the empty sequence, else True \[GR2\].
#[derive(Debug)]
pub struct XmlExistsOf(pub Evaluation);

impl ScalarFunction for XmlExistsOf {
    fn name(&self) -> &'static str {
        "XMLEXISTS"
    }

    fn per_call(&self) -> Option<super::super::PerCall<'_>> {
        Some(super::super::PerCall::XmlExists(&self.0))
    }

    fn return_type(&self, _: &[DataType]) -> Result<DataType> {
        Ok(DataType::Boolean)
    }

    fn call(&self, args: &[Value]) -> Result<Value> {
        self.call_in_statement(args, &NoSubqueries)
    }

    fn in_statement(&self) -> bool {
        true
    }

    fn call_in_statement(&self, args: &[Value], statement: &dyn Subqueries) -> Result<Value> {
        exists(&self.0, args, statement)
    }

    fn xml_filter(&self) -> Option<XmlFilter> {
        reduction_of(&self.0).map(XmlFilter::Exists)
    }

    fn raise_free(&self) -> bool {
        reduction_of(&self.0).is_some_and(|r| r.raise_free)
    }
}

/// \[EXTENSION\] RULES.md D106. XMLTABLE's row pattern as a filter of the
/// rows it is of, which keeps those it gives a row of. It is XMLEXISTS of
/// the pattern. The planner adds it where an XML index may find them, and
/// checks no row by it, as XMLTABLE gives no row of the others.
#[derive(Debug)]
pub struct XmlRowsOf(pub Evaluation);

impl ScalarFunction for XmlRowsOf {
    fn name(&self) -> &'static str {
        "XMLTABLE"
    }

    fn return_type(&self, _: &[DataType]) -> Result<DataType> {
        Ok(DataType::Boolean)
    }

    fn call(&self, args: &[Value]) -> Result<Value> {
        self.call_in_statement(args, &NoSubqueries)
    }

    fn in_statement(&self) -> bool {
        true
    }

    fn call_in_statement(&self, args: &[Value], statement: &dyn Subqueries) -> Result<Value> {
        exists(&self.0, args, statement)
    }

    fn xml_filter(&self) -> Option<XmlFilter> {
        reduction_of(&self.0).map(XmlFilter::Implied)
    }
}

/// A column of an XMLTABLE [§7.1 SR4e].
#[derive(Debug, Clone)]
pub enum TableColumn {
    /// FOR ORDINALITY, the row's item's place, from 1.
    Ordinality,
    /// A regular column.
    Regular(RegularColumn),
}

/// A regular column of an XMLTABLE [§7.1 SR4e ii].
#[derive(Debug, Clone)]
pub struct RegularColumn {
    /// Its column pattern's query, of the row's item as the context item.
    pub query: Arc<Query>,
    /// Whether its value is RETURNING CONTENT, a document node made of the
    /// query's value [§6.18 SR10a]. It is so of a type not XML(SEQUENCE).
    pub content: bool,
    /// The XMLCAST of that value, `Expr::Column(0)`, to the column's type.
    pub cast: Expr,
    /// Its default's place among the arguments.
    pub default: usize,
}

/// [§7.1] XMLTABLE. Of each item of its row pattern's value it gives a row.
/// Each column of the row is the ordinal, or the XMLCAST of its column
/// pattern's value of the item if that is not empty, else its default
/// \[SR4e ii 8\]. The rows are an array, as the collection of a collection
/// derived table.
#[derive(Debug)]
pub struct XmlTableOf {
    /// What evaluates the row pattern.
    pub rows: Evaluation,
    /// How many arguments the row pattern takes, the defaults after them.
    pub arguments: usize,
    /// The columns.
    pub columns: Vec<TableColumn>,
    /// The type of the array of rows.
    pub array: DataType,
}

impl ScalarFunction for XmlTableOf {
    fn name(&self) -> &'static str {
        "XMLTABLE"
    }

    fn return_type(&self, _: &[DataType]) -> Result<DataType> {
        Ok(self.array.clone())
    }

    fn call(&self, args: &[Value]) -> Result<Value> {
        self.call_in_statement(args, &NoSubqueries)
    }

    fn in_statement(&self) -> bool {
        true
    }

    fn call_in_statement(&self, args: &[Value], statement: &dyn Subqueries) -> Result<Value> {
        let passed_args = args.get(..self.arguments).unwrap_or_default();
        let Some(items) = self.rows.evaluate(passed_args, statement)? else { return Ok(Value::Array(Arc::from(Vec::new()))) };
        let mut rows = Vec::with_capacity(items.items().len());
        for (n, item) in items.into_items().into_iter().enumerate() {
            statement.interrupted()?;
            let mut row = Vec::with_capacity(self.columns.len());
            for column in &self.columns {
                row.push(self.column_value(column, (&item, n), args, statement)?);
            }
            rows.push(Value::Row(Arc::from(row)));
        }
        Ok(Value::Array(Arc::from(rows)))
    }

    /// Of a row pattern of the context item alone.
    fn xml_filter(&self) -> Option<XmlFilter> {
        let reduction = reduction_of(&self.rows).filter(|_| self.arguments == 1)?;
        Some(XmlFilter::NoRows(reduction, ScalarRef(Arc::new(XmlRowsOf(self.rows.clone())))))
    }
}

impl XmlTableOf {
    /// The value of `column` of the `n`th item, `item`, of the rows [§7.1
    /// SR4e ii 8]. It is CASE WHEN XMLEXISTS of its pattern THEN the XMLCAST
    /// of XMLQUERY of it ELSE its default END.
    fn column_value(&self, column: &TableColumn, (item, n): (&Item, usize), args: &[Value], statement: &dyn Subqueries) -> Result<Value> {
        let column = match column {
            TableColumn::Ordinality => {
                return Ok(Value::Exact(Decimal::new(i128::try_from(n).unwrap_or(i128::MAX).saturating_add(1), 0)));
            }
            TableColumn::Regular(c) => c,
        };
        let evaluation = Evaluation { query: Arc::clone(&column.query), context: true, source: None, ..self.rows.clone() };
        let value = evaluation.with(Some(item.clone()), Vec::new(), statement)?;
        if value.items().is_empty() {
            return Ok(args.get(column.default).cloned().unwrap_or(Value::Null));
        }
        let value = if column.content { document(&value)? } else { value };
        eval(&column.cast, &vec![Value::Xml(XmlValue::of(value))], statement)
    }
}

#[cfg(test)]
mod tests;
