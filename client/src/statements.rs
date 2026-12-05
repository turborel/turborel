//! \[EXTENSION\] Prepared statements over a connection [ISO/IEC 9075:1992
//! §17] (RULES.md D45). They are prepared once, their parameters' types and
//! columns described. They are executed, or, a query, its cursor opened
//! and its rows read a batch at a time, as often as asked. Granted
//! `cursors`, a statement has several cursors open at once, each numbered
//! by the caller. Granted `describe`, a statement or an open cursor is described again
//! (RULES.md D188). Granted `scroll`, a cursor is opened scrollable, and
//! moved by any orientation (RULES.md D3533).

use std::io::{Read, Write};

use turborel::catalog::QualifiedName;
pub use turborel::db::Orientation;
use turborel::params::{DynamicParameter, ParameterType};
use turborel::storage::Row;
use turborel::value::Value;
use turborel_protocol::{Attributes, Called, Column, Completed, Described, Reply, Request};

use crate::connection::{Connection, Outcome, Result};
use crate::frames::Answer;

/// A statement the server prepared, of a connection.
#[derive(Debug, Clone)]
pub struct Statement {
    pub(crate) number: u32,
    inputs: Vec<ParameterType>,
    columns: Vec<Column>,
    called: Option<Called>,
}

impl Statement {
    /// [ISO/IEC 9075-2:2023 §20.10 GR7] (RULES.md D977, D978) Each of its
    /// dynamic parameters, in order. It gives its type, and, of a CALL, the
    /// mode and ordinal position of the parameter whose argument holds it
    /// [ISO/IEC 9075-2:2023 §20.10 GR7e], as a server granting
    /// `parameter-modes` tells them. Told none, each is an input one.
    pub fn parameters(&self) -> Vec<DynamicParameter> {
        match &self.called {
            Some(called) => called.parameters.clone(),
            None => self.inputs.iter().cloned().map(DynamicParameter::input).collect(),
        }
    }

    /// [§17.9 GR4] The types of the dynamic parameters an execution gives
    /// values for, in order. Of a CALL, those of output parameters alone
    /// are not among them.
    pub fn inputs(&self) -> &[ParameterType] {
        &self.inputs
    }

    /// [ISO/IEC 9075-2:2023 §20.10 GR7e vi] Of a CALL of an SQL-invoked
    /// procedure, the procedure's specific name, as a server granting
    /// `parameter-modes` tells it.
    pub fn procedure(&self) -> Option<&QualifiedName> {
        self.called.as_ref().map(|c| &c.procedure)
    }

    /// [§17.9 GR3] The columns of its rows, of a query. Of a CALL there is
    /// one for each `?` of an output parameter, whose values `execute`
    /// gives as a row [ISO/IEC 9075-2:2023 §20.7 GR7a]. Another has none.
    pub fn columns(&self) -> &[Column] {
        &self.columns
    }
}

/// Rows of a cursor, and whether it has more.
#[derive(Debug, Clone)]
pub struct Batch {
    /// The rows.
    pub rows: Vec<Row>,
    /// Whether the cursor has more, which `fetch` reads. It is closed if
    /// not, but a scrollable cursor, which stays open until it is closed.
    /// Of that, it says whether the last move found a row.
    pub more: bool,
}

/// The request that executes `statement` with `values`, its cursor
/// numbered `cursor`, at most `rows` of a query's rows sent, all if 0; the
/// transaction ended with it if `ends`; carrying `attributes`.
pub(crate) fn execute_request(
    statement: &Statement,
    (cursor, values): (u32, &[Value]),
    rows: u32,
    (ends, attributes): (bool, Attributes),
) -> Request {
    Request::Execute { statement: statement.number, cursor, values: values.to_vec(), rows, ends, attributes, scroll: false }
}

impl<S: Read + Write> Connection<S> {
    /// The server's Complete, after `request`.
    pub(crate) fn completed(&mut self, request: &Request) -> Result<Completed> {
        self.send(request)?;
        self.completion()
    }

    /// The server's Complete, of a request sent.
    pub(crate) fn completion(&mut self) -> Result<Completed> {
        match self.receive()? {
            Reply::Complete(completed) => Ok(completed),
            Reply::Error(failure) => Err(self.failed(failure)),
            Reply::Lob(_)
            | Reply::Challenge(_)
            | Reply::Ready { .. }
            | Reply::Prepared { .. }
            | Reply::Description(_)
            | Reply::Rows(_)
            | Reply::Suspended
            | Reply::Notice(_)
            | Reply::Status { .. }
            | Reply::Pong
            | Reply::Debug(_)
            | Reply::Event(_) => Err(self.lose("[DESIGN] the server sent no completion")),
        }
    }

    /// [ISO/IEC 9075:1992 §17.6] Prepares `sql`, a `<preparable statement>`
    /// whose dynamic parameters are written `?`.
    ///
    /// # Errors
    ///
    /// The server's, SQLSTATE 42000 if it is not preparable, or a `?` takes
    /// no type where it stands. Or a connection failure.
    pub fn prepare(&mut self, sql: &str) -> Result<Statement> {
        let number = self.next_statement;
        self.next_statement = self.next_statement.wrapping_add(1);
        self.send(&Request::Prepare { statement: number, sql: sql.to_owned() })?;
        self.prepared()
    }

    /// The statement the server's Prepared describes.
    fn prepared(&mut self) -> Result<Statement> {
        match self.receive()? {
            Reply::Prepared { statement, parameters, columns, called } => {
                Ok(Statement { number: statement, inputs: parameters, columns, called })
            }
            Reply::Error(failure) => Err(self.failed(failure)),
            Reply::Lob(_)
            | Reply::Challenge(_)
            | Reply::Ready { .. }
            | Reply::Description(_)
            | Reply::Rows(_)
            | Reply::Suspended
            | Reply::Complete(_)
            | Reply::Notice(_)
            | Reply::Status { .. }
            | Reply::Pong
            | Reply::Debug(_)
            | Reply::Event(_) => Err(self.lose("[DESIGN] the server sent no Prepared")),
        }
    }

    /// [§17.10, §17.14] Executes `statement` with `values`. It gives a
    /// query's rows, all of them, or a CALL's output parameters' values, a
    /// row of its columns, or another statement's completion. Under
    /// `set_autocommit` it ends its transaction.
    ///
    /// # Errors
    ///
    /// The server's, SQLSTATE 07001 if `values` are not one for each
    /// parameter. The statement's. A connection failure.
    pub fn execute(&mut self, statement: &Statement, values: &[Value]) -> Result<Outcome> {
        let request = execute_request(statement, (0, values), 0, (self.autocommit, self.told.attributes()));
        self.send(&request)?;
        self.execute_reply(statement)
    }

    /// The reply to an Execute of `statement` sent, a query's rows, all of
    /// them, or another statement's completion.
    ///
    /// # Errors
    ///
    /// As `execute`'s.
    pub(crate) fn execute_reply(&mut self, statement: &Statement) -> Result<Outcome> {
        if statement.columns.is_empty() {
            return self.completion().map(Outcome::Done);
        }
        let (rows, _) = self.rows()?;
        Ok(Outcome::Rows { columns: statement.columns.clone(), rows })
    }

    /// [§17.14] Opens the cursor of `statement`, a query, with `values`. It
    /// gives at most `rows` of its rows, all if 0. The cursor is read within
    /// its transaction, which `set_autocommit` leaves. But under
    /// autocommit, the server granting `fetch-ends`, the transaction ends
    /// as the cursor does (RULES.md D199). It is committed once its last row
    /// is read or it is closed, and rolled back if a fetch fails.
    ///
    /// # Errors
    ///
    /// The server's, 24000 if its cursor is open. Those of `execute`.
    pub fn open_cursor(&mut self, statement: &Statement, values: &[Value], rows: u32) -> Result<Batch> {
        self.open_cursor_numbered((statement, 0), values, rows)
    }

    /// \[DESIGN\] Opens the cursor numbered `at.1` of the statement `at.0`,
    /// as `open_cursor` opens its one (RULES.md D188). A statement has
    /// several open at once, each of its own number, once `cursors` is
    /// granted. 0 is the one `open_cursor` opens.
    ///
    /// # Errors
    ///
    /// As `open_cursor`'s. A connection failure for a number other than 0
    /// if `cursors` was not granted.
    pub fn open_cursor_numbered(&mut self, (statement, cursor): (&Statement, u32), values: &[Value], rows: u32) -> Result<Batch> {
        self.needs(cursor == 0, turborel_protocol::capability::CURSORS)?;
        // Under autocommit, granted `fetch-ends`, the transaction ends as
        // the cursor does (RULES.md D199).
        let ends = self.autocommit && self.told.granted.has(turborel_protocol::capability::FETCH_ENDS);
        self.send(&execute_request(statement, (cursor, values), rows, (ends, self.told.attributes())))?;
        let (fetched, more) = self.rows()?;
        Ok(Batch { rows: fetched, more })
    }

    /// [§17.15] At most `rows` more rows of `statement`'s cursor, all if 0.
    ///
    /// # Errors
    ///
    /// The server's, 24000 if its cursor is not open. Or a connection failure.
    pub fn fetch(&mut self, statement: &Statement, rows: u32) -> Result<Batch> {
        self.fetch_numbered((statement, 0), rows)
    }

    /// At most `rows` more rows of the cursor numbered `at.1` of the
    /// statement `at.0`, all if 0 (`open_cursor_numbered`).
    ///
    /// # Errors
    ///
    /// As `fetch`'s.
    pub fn fetch_numbered(&mut self, (statement, cursor): (&Statement, u32), rows: u32) -> Result<Batch> {
        self.needs(cursor == 0, turborel_protocol::capability::CURSORS)?;
        self.send(&Request::Fetch { statement: statement.number, cursor, rows, orientation: Orientation::Next })?;
        let (fetched, more) = self.rows()?;
        Ok(Batch { rows: fetched, more })
    }

    /// \[EXTENSION\] Opens the cursor numbered `at.1` of the statement
    /// `at.0`, a query, scrollable, with `values` (RULES.md D3533). It gives
    /// at most `rows` of its rows from the first, all if 0. It stays open
    /// past its last row until `close_numbered`, and under autocommit,
    /// granted `fetch-ends`, its transaction ends as it is closed.
    ///
    /// # Errors
    ///
    /// As `open_cursor_numbered`'s. A connection failure if `scroll` was
    /// not granted, with nothing sent.
    pub fn open_scrollable(&mut self, (statement, cursor): (&Statement, u32), values: &[Value], rows: u32) -> Result<Batch> {
        self.needs(false, turborel_protocol::capability::SCROLL)?;
        self.needs(cursor == 0, turborel_protocol::capability::CURSORS)?;
        let ends = self.autocommit && self.told.granted.has(turborel_protocol::capability::FETCH_ENDS);
        let (statement, values, attributes) = (statement.number, values.to_vec(), self.told.attributes());
        self.send(&Request::Execute { statement, cursor, values, rows, ends, attributes, scroll: true })?;
        let (fetched, more) = self.rows()?;
        Ok(Batch { rows: fetched, more })
    }

    /// \[EXTENSION\] [ISO/IEC 9075:1992 §13.3] At most `rows` rows of the
    /// scrollable cursor numbered `at.1` of the statement `at.0`, all if 0.
    /// The first is the row `to` moves it to, and each after it the next
    /// (RULES.md D3533). None come where a move finds no row, before the
    /// first or after the last, and the cursor stays open.
    ///
    /// # Errors
    ///
    /// The server's, 24000 if the cursor is not open, 42000 if it is not
    /// scrollable and `to` is not NEXT. A connection failure if `scroll`
    /// was not granted, for `to` not NEXT, with nothing sent.
    pub fn fetch_scrolled(&mut self, (statement, cursor): (&Statement, u32), to: Orientation, rows: u32) -> Result<Batch> {
        self.needs(to == Orientation::Next, turborel_protocol::capability::SCROLL)?;
        self.needs(cursor == 0, turborel_protocol::capability::CURSORS)?;
        self.send(&Request::Fetch { statement: statement.number, cursor, rows, orientation: to })?;
        let (fetched, more) = self.rows()?;
        Ok(Batch { rows: fetched, more })
    }

    /// [§17.16] Closes `statement`'s cursor.
    ///
    /// # Errors
    ///
    /// The server's, 24000 if it is not open. Or a connection failure.
    pub fn close(&mut self, statement: &Statement) -> Result<()> {
        self.close_numbered((statement, 0))
    }

    /// Closes the cursor numbered `at.1` of the statement `at.0`.
    ///
    /// # Errors
    ///
    /// As `close`'s.
    pub fn close_numbered(&mut self, (statement, cursor): (&Statement, u32)) -> Result<()> {
        self.needs(cursor == 0, turborel_protocol::capability::CURSORS)?;
        self.completed(&Request::Close { statement: statement.number, cursor }).map(drop)
    }

    /// \[DESIGN\] `statement` described again by the server (RULES.md
    /// D188). It gives its parameters' types and its columns, as they are
    /// now.
    ///
    /// # Errors
    ///
    /// The server's, 26000 if the statement is no more. A connection
    /// failure if `describe` was not granted.
    pub fn describe(&mut self, statement: &Statement) -> Result<Statement> {
        self.needs(false, turborel_protocol::capability::DESCRIBE)?;
        self.send(&Request::Describe(Described::Statement(statement.number)))?;
        self.prepared()
    }

    /// \[DESIGN\] The columns of the open cursor numbered `at.1` of the
    /// statement `at.0` (RULES.md D188).
    ///
    /// # Errors
    ///
    /// The server's, 24000 if it is not open. A connection failure if
    /// `describe` was not granted.
    pub fn describe_cursor(&mut self, (statement, cursor): (&Statement, u32)) -> Result<Vec<Column>> {
        self.needs(false, turborel_protocol::capability::DESCRIBE)?;
        self.send(&Request::Describe(Described::Cursor { statement: statement.number, cursor }))?;
        // Its Description is its last reply, as no rows follow it.
        match self.receive_of(Answer::One)? {
            Reply::Description(columns) => Ok(columns),
            Reply::Error(failure) => Err(self.failed(failure)),
            Reply::Lob(_)
            | Reply::Challenge(_)
            | Reply::Ready { .. }
            | Reply::Prepared { .. }
            | Reply::Rows(_)
            | Reply::Suspended
            | Reply::Complete(_)
            | Reply::Notice(_)
            | Reply::Status { .. }
            | Reply::Pong
            | Reply::Debug(_)
            | Reply::Event(_) => Err(self.lose("[DESIGN] the server sent no Description")),
        }
    }

    /// [§17.7] Destroys `statement`.
    ///
    /// # Errors
    ///
    /// The server's, 24000 if its cursor is open. Or a connection failure.
    pub fn deallocate(&mut self, statement: Statement) -> Result<()> {
        let number = statement.number;
        // Taken by value, so it is of no use after.
        drop(statement);
        self.completed(&Request::Deallocate { statement: number }).map(drop)
    }
}
