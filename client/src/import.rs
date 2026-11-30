//! \[DESIGN\] Import (RULES.md D59). Rows are read from a `Source` and
//! inserted into a table over a connection, through a prepared INSERT
//! whose dynamic parameters take the table's columns' types [ISO/IEC
//! 9075:1992 §17.6 GR5], a batch of rows to each transaction. They are sent
//! by bulk copy, with no round trip per row, where the server grants it, no
//! bad row is to be skipped and no column is a large object's (RULES.md
//! D195). They go by column, no value made of a field, where the server
//! grants `columns` too and the source splits its records itself (D1148).
//! A source is any type that yields records of values, one at a time, so
//! memory is bounded by a record, whatever the source's size. `Delimited`
//! reads CSV [RFC 4180] and tab-separated text.

mod cells;
mod columns;
mod copied;
mod delimited;
mod insert;

use std::fmt;

use turborel::value::{DataType, Value};

pub use cells::Cells;
pub use delimited::{DEFAULT_MAX_RECORD, Delimited, Dialect};
pub use insert::{Cause, DEFAULT_BATCH, Import, ImportError, Imported, Rejected, import, rows};

/// Where in a source a record began, its number, the first 1, and the
/// line it began on, the first 1, if the source is made of lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Position {
    /// The record's number among the source's records of data, a header
    /// not counted.
    pub record: u64,
    /// The line it began on, of a source made of lines.
    pub line: Option<u64>,
}

impl fmt::Display for Position {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "record {}", self.record)?;
        if let Some(line) = self.line {
            write!(f, ", line {line}")?;
        }
        Ok(())
    }
}

/// What a source says of one of its fields, if it says. That is a name, which
/// names a column of the table, and a type, if it knows one.
#[derive(Debug, Clone, PartialEq)]
pub struct Heading {
    /// The name, read as an `<identifier>` if it is one, a regular one in
    /// upper case, else as written.
    pub name: String,
    /// The type of its values, if the source knows it.
    pub data_type: Option<DataType>,
}

/// A record of a source, a value for each of its fields, and where it
/// began.
#[derive(Debug, Clone)]
pub struct Record {
    /// The values, one a field. A value is cast to its column's type as
    /// it is inserted [ISO/IEC 9075:1992 §17.9 GR5f, g], so a source that
    /// knows no types gives character strings, and null.
    pub values: Vec<Value>,
    /// Where it began.
    pub position: Position,
}

/// Why a source cannot give its next record, what is wrong, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceError {
    /// Where the record began.
    pub position: Position,
    /// What is wrong, in plain words.
    pub message: String,
}

impl fmt::Display for SourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.position, self.message)
    }
}

impl std::error::Error for SourceError {}

/// \[DESIGN\] Where rows to import come from (RULES.md D59). A program may
/// implement it for any format. `Delimited` reads CSV and tab-separated
/// text.
///
/// `headings` is asked once, before the first record. Then `record` is
/// asked until it gives none, and it gives none again if asked after. A
/// source holds no more than a record at a time, however long it is, so
/// memory is bounded. It refuses a record past a bound of its own, rather
/// than read the rest of its input looking for its end.
pub trait Source {
    /// Its fields' names and types, if it knows them, as of a header row.
    /// It gives none if it does not, and its fields are then taken as the
    /// table's columns in order.
    ///
    /// # Errors
    ///
    /// Why it cannot be read, and where.
    fn headings(&mut self) -> Result<Option<Vec<Heading>>, SourceError>;

    /// The next record, none at the end.
    ///
    /// # Errors
    ///
    /// Why it cannot be read, and where. A source cannot go on after.
    fn record(&mut self) -> Result<Option<Record>, SourceError>;

    /// \[DESIGN\] Whether it splits its records into `Cells` itself, by
    /// `record_into`, with no value made of a field (RULES.md D1148). A bulk
    /// copy then sends them by column. It is false unless a source says so.
    fn splits(&self) -> bool {
        false
    }

    /// The next record's fields appended to `cells`, each its text or
    /// null, as `record` would give them as character strings and nulls.
    /// It returns where it began, or none at the end. By default it appends
    /// `record`'s values, each a null or a character string. It is asked
    /// only of a source that `splits`.
    ///
    /// # Errors
    ///
    /// As `record`'s, and by default a value of a record neither null nor
    /// a character string.
    fn record_into(&mut self, cells: &mut Cells) -> Result<Option<Position>, SourceError> {
        let Some(record) = self.record()? else { return Ok(None) };
        for value in &record.values {
            match value {
                Value::Null => cells.null(),
                Value::Char(text) => cells.text(text),
                other @ (Value::Exact(_)
                | Value::Approx(_)
                | Value::DecFloat(_)
                | Value::Binary(_)
                | Value::Bool(_)
                | Value::Datetime(_)
                | Value::Interval(_)
                | Value::Array(_)
                | Value::Multiset(_)
                | Value::Structured(_)
                | Value::Reference(_)
                | Value::Json(_)
                | Value::Row(_)
                | Value::Lob(_)
                | Value::Extension(_)
                | Value::Xml(_)) => {
                    let message = format!("[DESIGN] the value {other:?} is not a field's text");
                    return Err(SourceError { position: record.position, message });
                }
            }
        }
        Ok(Some(record.position))
    }
}
