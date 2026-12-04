//! \[EXTENSION\] A statement of a user whose log is on, kept as it ends
//! (RULES.md D2982 to D2984, D2988). The calls that give a session a
//! statement as text run it through `Session::logged`: `execute` and
//! `run`, `direct`, `open_cursor`, `declare_cursor`, `prepare`,
//! `execute_prepared` and its kinds, and `open_prepared`. A call within
//! one of them, as `direct` runs `run`, is the same statement, and keeps
//! no entry of its own.
//!
//! While no user's log is on, a statement asks one flag, which each
//! snapshot published sets, and does nothing more (D2983). Else a session
//! of a user whose log is not on looks its user up once, in its snapshot.
//!
//! A statement that completes or fails is kept as its call returns, before
//! its reply. One refused or failed is kept with the condition's
//! SQLSTATE, and a prepared statement refused as it is prepared too, while
//! one prepared is kept as it runs. A query's entry is kept as its cursor
//! is closed, with the rows fetched from it, and the SQLSTATE of a fetch
//! that failed, else the warning it opened with, if any (D2982).
//!
//! An entry that cannot be kept fails its statement, as its reply then
//! says, whatever it did. A member of a group that takes no change, as a
//! following one, keeps no entry, so a statement of a user whose log is
//! on is refused there before it runs (D2988).

use std::cell::Cell;

use super::LoggedStatement;
use crate::db::{Completion, Cursor, Database, Direct, Prepared, Session};
use crate::error::{Result, SqlState};
use crate::storage::Row;
use crate::value::Value;

/// \[EXTENSION\] Whether a session runs a statement it keeps an entry of
/// now, so a call within it keeps none (RULES.md D2982).
#[derive(Debug, Default)]
pub(in crate::db) struct Logging(Cell<bool>);

/// \[EXTENSION\] A statement of a user whose log is on, as it runs.
#[derive(Debug)]
pub(in crate::db) struct Logged {
    entry: LoggedStatement,
}

/// \[EXTENSION\] What a call that runs a statement gives, as its entry is
/// kept (RULES.md D2982).
pub(in crate::db) trait Logs {
    /// The entry `logged`, completed by what the call gave, to keep now;
    /// none if it is kept later, as a cursor's is, or not at all.
    fn logs(&mut self, session: &Session, logged: Logged) -> Option<Logged>;
}

impl Logged {
    /// It completed as `state` says, having changed or given `rows` rows.
    fn completed(mut self, state: SqlState, rows: u64) -> Logged {
        self.entry.state = state;
        self.entry.rows = rows;
        self
    }
}

impl Logs for Completion {
    fn logs(&mut self, session: &Session, logged: Logged) -> Option<Logged> {
        Some(logged.completed(self.sqlstate(), u64::try_from(session.rows_affected()).unwrap_or(u64::MAX)))
    }
}

impl Logs for (Completion, Vec<Value>) {
    fn logs(&mut self, session: &Session, logged: Logged) -> Option<Logged> {
        self.0.logs(session, logged)
    }
}

/// A cursor declared completes with no rows.
impl Logs for () {
    fn logs(&mut self, _: &Session, logged: Logged) -> Option<Logged> {
        Some(logged.completed(SqlState::SUCCESSFUL_COMPLETION, 0))
    }
}

/// \[EXTENSION\] RULES.md D2982. A query's entry is kept as its cursor is
/// closed, as the warning it opened with, if any, says.
impl Logs for Cursor {
    fn logs(&mut self, session: &Session, logged: Logged) -> Option<Logged> {
        self.logged = Some(Box::new(logged.completed(session.warning().unwrap_or(SqlState::SUCCESSFUL_COMPLETION), 0)));
        None
    }
}

impl Logs for Direct {
    fn logs(&mut self, session: &Session, logged: Logged) -> Option<Logged> {
        match self {
            Direct::Rows(cursor) => cursor.logs(session, logged),
            Direct::Done(done) => done.logs(session, logged),
        }
    }
}

/// \[EXTENSION\] RULES.md D2982. A statement prepared is kept as it runs,
/// and only one refused as it is prepared is kept then.
impl Logs for Prepared {
    fn logs(&mut self, _: &Session, _: Logged) -> Option<Logged> {
        None
    }
}

impl Session {
    /// \[EXTENSION\] [ISO/IEC 9075-2:2023 §20.7 GR7a] `execute_prepared`,
    /// and the values of `p`'s output dynamic parameters, of a CALL, in the
    /// order of its columns; none of another statement.
    ///
    /// # Errors
    ///
    /// As `execute_prepared`.
    pub fn execute_prepared_out(&self, p: &Prepared, values: &[Value]) -> Result<(Completion, Vec<Value>)> {
        self.logged(p.sql(), || self.prepared_out_unlogged(p, values))
    }

    /// \[EXTENSION\] [ISO/IEC 9075:1992 §17.14] Opens `p`, a query, as an
    /// unnamed cursor, with `values` for its parameters, as `open_cursor`
    /// opens one.
    ///
    /// # Errors
    ///
    /// SQLSTATE 07005 if `p` is not a query [§17.13 GR2]; 07001 if `values`
    /// are not one for each parameter [§17.9 GR5a]; CAST's; the cursor's.
    pub fn open_prepared(&self, p: &Prepared, values: &[Value]) -> Result<Cursor> {
        self.logged(p.sql(), || self.opened_unlogged(p, values))
    }

    /// \[EXTENSION\] `run`, the call of the statement `sql`, its entry kept
    /// if its session's user's log is on (RULES.md D2982). A failure to keep
    /// it is the call's.
    ///
    /// # Errors
    ///
    /// `run`'s. As `begin_logged` before it runs; as `Database::keep` after.
    pub(in crate::db) fn logged<T: Logs>(&self, sql: &str, run: impl FnOnce() -> Result<T>) -> Result<T> {
        // [EXTENSION] RULES.md D2983. The one branch a statement takes while
        // no user's log is on, and a call within a statement kept takes.
        if !self.db.logs_any_statements() || self.logging.0.get() {
            return run();
        }
        let Some(logged) = self.begin_logged(sql)? else { return run() };
        self.logging.0.set(true);
        let mut outcome = run();
        self.logging.0.set(false);
        let now = match outcome.as_mut() {
            Ok(done) => done.logs(self, logged),
            Err(e) => Some(logged.completed(e.sqlstate(), 0)),
        };
        match now {
            Some(ended) => self.db.keep(ended).and(outcome),
            None => outcome,
        }
    }

    /// The entry of `sql` begun now, if its session's user, as it signed in,
    /// has its log on.
    ///
    /// # Errors
    ///
    /// As `Session::own_snapshot`. RULES.md D2988. As `taking_changes` of a
    /// database with a log that takes no change, as a following one.
    fn begin_logged(&self, sql: &str) -> Result<Option<Logged>> {
        let st = self.own_snapshot()?;
        if !st.users.logs_statements(&self.started) {
            return Ok(None);
        }
        if st.log.is_some() {
            st.tx.taking_changes()?;
        }
        let entry = LoggedStatement {
            user: self.started.clone(),
            text: sql.to_owned(),
            began: st.clock.now(),
            ended: 0,
            state: SqlState::SUCCESSFUL_COMPLETION,
            rows: 0,
        };
        Ok(Some(Logged { entry }))
    }
}

impl Database {
    /// \[EXTENSION\] Keeps `logged`, ended now, appended to the log under
    /// the checkpoint's gate and synced, so it is durable on every member
    /// of a group before its statement's reply (RULES.md D2984).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed; as `taking_changes`; the
    /// log's, if it cannot append or sync the record.
    pub(in crate::db) fn keep(&self, logged: Logged) -> Result<()> {
        let st = self.snapshot()?;
        let log = st.log.as_deref();
        let entry = LoggedStatement { ended: st.clock.now(), ..logged.entry };
        let at = {
            let _gate = st.tx.gate.enter();
            // A database deposed since its statement began logs nothing more.
            if log.is_some() {
                st.tx.taking_changes()?;
            }
            st.ran.statement_log.append(log, entry, st.statement_retention())?
        };
        match log.zip(at) {
            Some((log, at)) => st.tx.sync(log, at),
            None => Ok(()),
        }
    }
}

impl Logged {
    /// \[EXTENSION\] Counts in a cursor's entry the row `next` fetched, or
    /// the SQLSTATE of the failure it is (RULES.md D2982).
    pub(in crate::db) fn fetched(&mut self, next: &Result<Option<Row>>) {
        match next {
            Ok(Some(_)) => self.entry.rows = self.entry.rows.saturating_add(1),
            Ok(None) => {}
            Err(e) => self.entry.state = e.sqlstate(),
        }
    }
}

impl Cursor {
    /// \[EXTENSION\] Keeps its entry, if it has one, as it is closed
    /// (RULES.md D2982). A close returns nothing, so a failure to keep it
    /// is told as an event, as a failed fetch's is (RULES.md D40).
    pub(in crate::db) fn log_closed(&mut self) {
        if let Some(logged) = self.logged.take() {
            // A failure of the log stops its changes, and is told as it is.
            let _ = self.db.noted(self.db.keep(*logged));
        }
    }
}

// Unit tests of the one branch a statement takes while no user's log is on
// (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use crate::db::Database;

    /// Verifies: [EXTENSION] RULES.md D2983. While no user's log is on, the
    /// flag a statement asks is down, so its session takes no snapshot of
    /// its own to look its user up, and keeps no entry; the flag rises as a
    /// user's log is turned on, and falls as the last is turned off. A
    /// user's statements are then kept, and another's are not, its session
    /// taking the one branch past the flag.
    #[test]
    fn a_statement_with_no_log_on_takes_one_branch() {
        let db = Database::new();
        db.create_user("ANN", b"x").unwrap();
        db.create_user("BOB", b"x").unwrap();
        db.schema("CREATE SCHEMA AUTHORIZATION BOB").unwrap();
        let bob = db.session("BOB");
        assert!(!db.logs_any_statements(), "no log is on");
        bob.run("COMMIT").unwrap();
        assert!(bob.published.borrow().is_some(), "a statement's call takes its snapshot");
        bob.published.borrow_mut().take();
        assert!(bob.logged("COMMIT", || Ok(())).is_ok());
        assert!(bob.published.borrow().is_none(), "the branch took no snapshot");
        db.set_statement_log("ANN", true).unwrap();
        assert!(db.logs_any_statements(), "a log is on");
        bob.run("COMMIT").unwrap();
        db.session("ANN").run("ROLLBACK").unwrap();
        let kept: Vec<String> = db.statement_log().unwrap().iter().map(|(_, e)| format!("{} {}", e.user, e.text)).collect();
        assert_eq!(kept, ["ANN ROLLBACK"]);
        db.set_statement_log("ANN", false).unwrap();
        assert!(!db.logs_any_statements(), "the last log is off");
    }
}
