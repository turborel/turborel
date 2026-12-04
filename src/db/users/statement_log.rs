//! \[EXTENSION\] The log of one user's statements (RULES.md D2980 to
//! D2989). The owner, or a holder of USER_ADMIN that manages the user,
//! turns it on and off by `ALTER USER name SET STATEMENT LOG ON|OFF`.
//! Whether a user's log is on is kept with the user, logged, checkpointed
//! and so replicated as its limits are (D2981).
//!
//! While it is on, each statement the user's sessions are given as text
//! is kept whole, with when it began and ended by the database's clock,
//! its SQLSTATE and the rows it changed or gave (D2982). A statement
//! refused or failed is kept as any other. Each entry is a record of the
//! log of no transaction, synced before the statement's reply, so a crash
//! or a failover loses none that was answered (D2984). The entries are
//! kept in memory and at the end of each checkpoint's image (D2985), and
//! STATEMENT_LOG.RETAIN_DAYS and STATEMENT_LOG.RETAIN_BYTES bound them
//! (D2986). INFORMATION_SCHEMA.STATEMENT_LOG shows them to the owner, and
//! to a holder of USER_ADMIN those of the users it manages (D2987).
//!
//! Turned off, a user's log takes no more entries and keeps those it has
//! until retention removes them. A user dropped keeps its entries too.

mod kept;
mod run;

use std::sync::Arc;

use super::{Act, Asker, Database, State, Users, refused};
use crate::bytes::{Put, Reader};
use crate::error::{Result, SqlState};
use crate::log::record::Change;
use crate::settings::{STATEMENT_LOG_RETAIN_BYTES, STATEMENT_LOG_RETAIN_DAYS};

pub use kept::StatementLog;
pub(crate) use kept::{Positioned, Retention, put_kept, statement_logs};
pub(in crate::db) use run::{Logged, Logging};

/// \[EXTENSION\] One statement of a user whose log is on, as the log keeps
/// it (RULES.md D2982).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoggedStatement {
    /// The user, as it signed in.
    pub user: String,
    /// The statement's text, whole, as its session was given it.
    pub text: String,
    /// When it began, in microseconds from 1970, by the database's clock.
    pub began: i64,
    /// When it ended, likewise. A query's ends as its cursor is closed.
    pub ended: i64,
    /// Its SQLSTATE: its completion's, or the condition that refused or
    /// failed it.
    pub state: SqlState,
    /// The rows it changed, or a query's that it gave.
    pub rows: u64,
}

impl LoggedStatement {
    /// The bytes it is counted as under STATEMENT_LOG.RETAIN_BYTES: its
    /// user's and its text's, and its fixed fields as a record keeps them
    /// (RULES.md D2986).
    pub fn bytes(&self) -> u64 {
        let text = self.user.len().saturating_add(self.text.len()).saturating_add(FIXED_BYTES);
        u64::try_from(text).unwrap_or(u64::MAX)
    }
}

/// The bytes a record keeps of an entry beside its strings: the two
/// lengths of its strings, its two times, its SQLSTATE's length and five
/// characters, and its rows.
const FIXED_BYTES: usize = 4 + 4 + 8 + 8 + 4 + 5 + 8;

/// Writes `entry` as the log and an image keep it: its user, its text, its
/// times, its SQLSTATE and its rows.
pub(crate) fn put_logged(out: &mut Vec<u8>, entry: &LoggedStatement) {
    out.put_str(&entry.user);
    out.put_str(&entry.text);
    out.put_u64(entry.began.cast_unsigned());
    out.put_u64(entry.ended.cast_unsigned());
    out.put_str(entry.state.as_str());
    out.put_u64(entry.rows);
}

/// The entry `put_logged` wrote.
///
/// # Errors
///
/// SQLCODE -916 if the bytes end too soon or keep no SQLSTATE.
pub(crate) fn logged(r: &mut Reader<'_>) -> Result<LoggedStatement> {
    let (user, text) = (r.str()?, r.str()?);
    let (began, ended) = (r.u64()?.cast_signed(), r.u64()?.cast_signed());
    let written = r.str()?;
    let state = state_of(&written).ok_or_else(|| r.corrupt(&format!("{written} is no SQLSTATE")))?;
    Ok(LoggedStatement { user, text, began, ended, state, rows: r.u64()? })
}

/// The SQLSTATE `s` writes, five characters each a digit or a simple Latin
/// upper case letter, of class 00 too, as a statement's completion may be.
fn state_of(s: &str) -> Option<SqlState> {
    let bytes: [u8; 5] = s.as_bytes().try_into().ok()?;
    bytes.iter().all(|b| b.is_ascii_digit() || b.is_ascii_uppercase()).then(|| SqlState::of_bytes(bytes))
}

/// Writes the user `name` and whether its log is `on`, as the log keeps
/// them.
pub(crate) fn put_statement_log(out: &mut Vec<u8>, name: &str, on: bool) {
    out.put_str(name);
    out.put_u8(u8::from(on));
}

/// The record `put_statement_log` wrote.
///
/// # Errors
///
/// SQLCODE -916 if the bytes end too soon.
pub(crate) fn statement_log_change(r: &mut Reader<'_>) -> Result<Change> {
    Ok(Change::UserStatementLog { name: r.str()?, on: r.u8()? != 0 })
}

impl Users {
    /// \[EXTENSION\] Whether the log of `name`'s statements is on (RULES.md
    /// D2981).
    pub(crate) fn logs_statements(&self, name: &str) -> bool {
        self.statement_logs.contains(name)
    }

    /// Whether any user's log is on, which a statement asks first so a
    /// database with none looks no user up (RULES.md D2983).
    pub(crate) fn any_statement_log(&self) -> bool {
        !self.statement_logs.is_empty()
    }

    /// The users whose log is on, in order of name.
    pub(crate) fn all_statement_logs(&self) -> impl Iterator<Item = &String> {
        self.statement_logs.iter()
    }

    /// Turns `name`'s log on or off, as a log record or an image says. The
    /// record was checked when it was made.
    pub(crate) fn replay_statement_log(&mut self, name: &str, on: bool) {
        let all = Arc::make_mut(&mut self.statement_logs);
        if on {
            all.insert(name.to_owned());
        } else {
            all.remove(name);
        }
    }
}

impl State {
    /// Turns the log of `name`'s statements on or off, and logs it.
    pub(super) fn define_statement_log(&mut self, name: &str, on: bool) -> Result<()> {
        if !self.users.exists(name) {
            return Err(refused(&format!("there is no user {name}")));
        }
        self.users.replay_statement_log(name, on);
        self.log_definition(None, Change::UserStatementLog { name: name.to_owned(), on })
    }

    /// The bounds of the log of statements, as STATEMENT_LOG.RETAIN_DAYS
    /// and STATEMENT_LOG.RETAIN_BYTES set them now (RULES.md D2986).
    pub(crate) fn statement_retention(&self) -> Retention {
        let days = u64::try_from(self.settings.integer(STATEMENT_LOG_RETAIN_DAYS)).unwrap_or(0);
        let bytes = u64::try_from(self.settings.integer(STATEMENT_LOG_RETAIN_BYTES)).unwrap_or(0);
        Retention { days, bytes, now: self.clock.now() }
    }
}

impl Database {
    /// \[EXTENSION\] Turns the log of the user `name`'s statements on or off
    /// (RULES.md D2980). Turned off, it keeps its entries until retention
    /// removes them.
    ///
    /// # Errors
    ///
    /// SQLCODE -103 if there is no such user; any error of the log.
    pub fn set_statement_log(&self, name: &str, on: bool) -> Result<()> {
        self.change(|st| st.define_statement_log(name, on))
    }

    /// `set_statement_log`, asked by `asker`, which manages `name` (RULES.md
    /// D2980, D2743).
    pub(super) fn statement_log_by(&self, asker: Asker<'_>, name: &str, on: bool) -> Result<()> {
        self.change(|st| {
            st.may_manage(asker, name, Act::Change)?;
            st.define_statement_log(name, on)
        })
    }

    /// \[EXTENSION\] Whether the log of the user `name`'s statements is on
    /// (RULES.md D2981).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn logs_statements(&self, name: &str) -> Result<bool> {
        Ok(self.snapshot()?.users.logs_statements(name))
    }

    /// \[EXTENSION\] Every entry of the log of statements, each with the
    /// position of its record, oldest first, past what retention removed
    /// (RULES.md D2985, D2986).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn statement_log(&self) -> Result<Vec<(u64, Arc<LoggedStatement>)>> {
        let st = self.snapshot()?;
        Ok(st.ran.statement_log.all(st.statement_retention()))
    }
}

// Unit tests of an entry and of a user's switch as the log keeps them
// (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [EXTENSION] RULES.md D2982, D2981. An entry reads back as
    /// written, its times before 1970 among them; a SQLSTATE that is none
    /// is refused as damage; a user's switch reads back on and off.
    #[test]
    fn an_entry_and_a_switch_read_back_as_written() {
        let entry = LoggedStatement {
            user: "ANN".into(),
            text: "SELECT 'é' FROM T".into(),
            began: -5,
            ended: 7,
            state: SqlState::DIVISION_BY_ZERO,
            rows: u64::MAX,
        };
        let mut out = Vec::new();
        put_logged(&mut out, &entry);
        assert_eq!(logged(&mut Reader::new(&out, "entry")).unwrap(), entry);
        assert_eq!(entry.bytes(), u64::try_from(3 + 18 + FIXED_BYTES).unwrap());
        let mut bad = Vec::new();
        put_logged(&mut bad, &LoggedStatement { state: SqlState::SUCCESSFUL_COMPLETION, ..entry });
        let at = bad.len() - 8 - 5;
        bad[at] = b'a';
        assert!(logged(&mut Reader::new(&bad, "entry")).is_err(), "no SQLSTATE");
        for on in [true, false] {
            let mut switch = Vec::new();
            put_statement_log(&mut switch, "BOB", on);
            let read = statement_log_change(&mut Reader::new(&switch, "switch")).unwrap();
            assert!(matches!(read, Change::UserStatementLog { ref name, on: was } if name == "BOB" && was == on), "{on}");
        }
    }
}
