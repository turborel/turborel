//! \[DESIGN\] Unnamed cursors. One is a `<cursor specification>` read in one
//! call, `Session::open_cursor`, as direct SQL's queries are, or a prepared
//! query's (`Session::open_prepared`). Its rows are read as they are
//! fetched (`db/stream.rs`).

use std::sync::{Arc, Mutex};

use super::area::commands::{self, Command};
use super::stream::Stream;
use super::{Completion, Cursor, Session, State, rule};
use crate::ast::{CursorSpecification, Updatability};
use crate::binder::OutColumn;
use crate::error::Result;
use crate::lexer::Lexed;
use crate::params::Params;
use crate::txn::Txn;

impl Session {
    /// \[DESIGN\] Reads a `<cursor specification>` [X3.135-1986 §8.3] in one
    /// call. It gives an unnamed cursor's rows, as FETCH would return them
    /// but without assigning them to parameters. It runs in the session's
    /// transaction, and is closed when that transaction ends.
    ///
    /// # Errors
    ///
    /// Any error of the cursor specification or of reading its rows.
    pub fn open_cursor(&self, sql: &str) -> Result<Cursor> {
        self.logged(sql, || self.open_lexed(sql, None))
    }

    /// `open_cursor` of `sql`, lexed whole as `lexed` gives it, if its
    /// caller lexed it (`Session::direct`). Its entry in its user's log is
    /// kept by its caller.
    pub(super) fn open_lexed(&self, sql: &str, lexed: Option<Result<Lexed>>) -> Result<Cursor> {
        self.wait_if_hinted(sql)?;
        // [ISO/IEC 9075:1992 §18.1 Table 22] It is a <direct select
        // statement: multiple rows>.
        self.open_with((commands::SELECT_ROWS, commands::UNRECOGNIZED), |call| self.open_in(call, (sql, lexed), &Params::new()))
    }

    /// \[EXTENSION\] `open_cursor` of `sql`, with the parameters `params`,
    /// unhinted (`db/embedding/queue.rs`).
    pub(in crate::db) fn open_cursor_with(&self, sql: &str, params: &Params) -> Result<Cursor> {
        self.open_with((commands::SELECT_ROWS, commands::UNRECOGNIZED), |call| self.open_in(call, (sql, None), params))
    }

    /// An unnamed cursor `open` opens in a call, as `open_cursor` opens
    /// one. The diagnostics area names it as `command` says.
    pub(super) fn open_with(&self, command: (Command, Command), open: impl FnOnce(&super::Call<'_>) -> Result<Cursor>) -> Result<Cursor> {
        let call = self.enter()?;
        self.emptied(command);
        // [EXTENSION] Counted under its user's STATEMENT LIMIT while it
        // opens (RULES.md D1486).
        let admitted = self.admit(&call);
        let opened = admitted.and_then(|_running| open(&call));
        // [ISO/IEC 9075:1992 §3.3.4.1] It completes with any warning its
        // rows raised as it opened (`Session::warning`).
        let warned = Completion::Success.warned(self.raised());
        self.diagnosed(opened, |_| warned.sqlstate())
    }

    /// The cursor of `sql`, with the parameters `params`, in the call
    /// `call`. It is lexed as `lexed` gives it, if given.
    pub(super) fn open_in(&self, call: &super::Call<'_>, (sql, lexed): (&str, Option<Result<Lexed>>), params: &Params) -> Result<Cursor> {
        // Lexed once, for its text and its parser alike.
        let lexed = lexed.unwrap_or_else(|| crate::lexer::lexed(sql));
        let text = self.stop.activity().text_of(sql, || crate::system::Text::of_lexed(sql, lexed.as_ref().ok()));
        let timed = self.timed(call.state(), || sql.to_owned(), &text);
        let spec = Self::parse_lexed_cursor(call.state(), lexed?, params)?;
        Self::unnamed_only(&spec)?;
        self.unnamed(call, timed, |st, tx| self.open_rows(st, tx, &spec, (params, None)))
    }

    /// Refuses `spec`, the specification of an unnamed cursor, if it is
    /// FOR UPDATE, because no positioned statement names an unnamed cursor.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if it is FOR UPDATE.
    pub(super) fn unnamed_only(spec: &CursorSpecification) -> Result<()> {
        if let Some(Updatability::Update(_)) = spec.updatability {
            return Err(rule(
                "[DESIGN] an unnamed cursor is read-only: no positioned statement names it, so it is not FOR UPDATE".to_owned(),
            ));
        }
        Ok(())
    }

    /// An unnamed cursor, opened in the call `call` and the session's
    /// transaction over the rows `rows` gives, its work timed by `timed`.
    pub(super) fn unnamed(
        &self,
        call: &super::Call<'_>,
        mut timed: Option<super::slow::Timed<String>>,
        rows: impl FnOnce(&Arc<State>, &Txn) -> Result<(Vec<OutColumn>, Stream)>,
    ) -> Result<Cursor> {
        let st = call.state();
        let tx = self.ensure_transaction(st);
        call.runs(&tx);
        self.begin_in(st, &tx, false)?;
        let _compiling = self.compiling(st, tx.id);
        let (columns, rows) = rows(st, &tx).map_err(|e| st.fail_statement(&tx, &e).err().unwrap_or(e))?;
        let rows = Arc::new(Mutex::new(Some(rows)));
        // The cursors closed since are forgotten first. So a transaction
        // that runs many statements, as one reading at a snapshot for each
        // does under autocommit, holds the open ones alone, and every
        // statement that looks at them looks at no more (`cursors_open`).
        let mut inner = self.inner.borrow_mut();
        inner.anonymous.retain(|open| open.strong_count() > 0);
        inner.anonymous.push(Arc::downgrade(&rows));
        drop(inner);
        if let Some(opened) = timed.as_mut() {
            opened.paused();
        }
        self.replied(&tx, Ok(()))?;
        Ok(Cursor { columns, rows, db: self.db.clone(), stop: Arc::clone(&self.stop), timed, zone: self.now.get().zone, logged: None })
    }
}

// Unit tests of the open cursors a session keeps track of (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
