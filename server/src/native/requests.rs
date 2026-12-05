//! What a session's worker does with a request (RULES.md D45). It runs
//! statements, prepared ones among them [ISO/IEC 9075:1992 §17], and their
//! cursors. The replies are gathered and written a batch's worth at a time,
//! the rest with the last (`Outgoing`). A small result so takes one write,
//! and the small results of pipelined requests take one between them
//! (`native/lent.rs`, RULES.md D231).
//!
//! \[EXTENSION\] A request that ends the transaction with its statement
//! commits once the statement is done, or rolls back if it failed. Its one
//! reply says no transaction is active, so a statement that is its own
//! transaction is one request and one reply. Nothing else runs with a
//! statement, so its reply is never held back while another may wait on a
//! client reading it.

use std::collections::{HashMap, HashSet};
use std::mem;
use std::sync::Arc;
use std::time::Instant;

use turborel::binder::OutColumn;
use turborel::db::{Completion, Database, Direct, Orientation, Prepared, Session};
use turborel::error::{Code, Result, SqlError, SqlState};
use turborel::storage::Row;
use turborel::storage::lanes::Lanes;
use turborel::value::Value;
use turborel_protocol::Called;
use turborel_protocol::capability::{DECLARED_TYPES, PARAMETER_MODES};
use turborel_protocol::{
    Attributes, Capabilities, Column, Completed, DebugRequest, Described, Failure, LobRequest, Reply, Timing, row_size,
};

use super::copy::{self, Copy};
use super::debugging::Debugging;
use super::status::Status;
use crate::shown::{Present, Requests};
pub(super) use outgoing::Outgoing;
use scrolled::Reading;

mod debugged;
mod ended;
mod outgoing;
mod replied;
mod scrolled;
mod timed;
mod transaction_ends;

/// The number of a prepared statement and of one of its cursors, the
/// client's to choose (RULES.md D188). The cursor's is 0 for its one
/// cursor.
pub(super) type At = (u32, u32);

/// What a worker is asked to do.
pub(super) enum Work {
    /// A `<direct SQL statement>` and all its rows, the transaction ended
    /// with it if `ends`. It is several, run in order, if `multi` (RULES.md
    /// D192). It runs with the request's `attributes` (D191).
    Query { sql: String, ends: bool, attributes: Option<Arc<Attributes>>, multi: bool },
    /// [§17.6] A statement to prepare as number `.0`.
    Prepare(u32, String),
    /// [§17.10, §17.14] Statement `at.0` executed with `values`. A query's
    /// cursor is numbered `at.1`, scrollable if `scroll` (RULES.md D3533),
    /// and at most `rows` of its rows are sent, all if 0. The transaction
    /// ends with it if `ends`.
    Execute { at: At, values: Vec<Value>, rows: u32, ends: bool, attributes: Option<Arc<Attributes>>, scroll: bool },
    /// [§17.15] At most `.1.0` more rows of the cursor `.0`, the first where
    /// `.1.1` moves it.
    Fetch(At, (u32, Orientation)),
    /// [§17.16] The cursor `.0` closed.
    Close(At),
    /// [§17.7] Statement `.0` destroyed.
    Deallocate(u32),
    /// \[DESIGN\] What a client asks of a large object by its locator
    /// (`native/lobs.rs`).
    Lob(LobRequest),
    /// \[DESIGN\] A prepared statement or an open cursor described.
    Describe(Described),
    /// \[DESIGN\] A copy into `table`'s `columns` begun (`native/copy.rs`).
    CopyIn { table: String, columns: Vec<String>, ends: bool },
    /// Rows of the copy.
    CopyData(Vec<Row>),
    /// Rows of the copy by column (RULES.md D1148).
    CopyColumns(Lanes),
    /// The copy's end, abandoned if `.0`.
    CopyEnd(bool),
    /// \[EXTENSION\] A debugger's request (`requests/debugged.rs`).
    Debug(DebugRequest),
}

impl Work {
    /// Whether it is of a copy under way.
    fn copies(&self) -> bool {
        match self {
            Work::CopyData(_) | Work::CopyColumns(_) | Work::CopyEnd(_) => true,
            Work::Query { .. }
            | Work::Prepare(..)
            | Work::Execute { .. }
            | Work::Fetch(..)
            | Work::Close(_)
            | Work::Deallocate(_)
            | Work::Lob(_)
            | Work::Describe(_)
            | Work::CopyIn { .. }
            | Work::Debug(_) => false,
        }
    }
}

/// A cursor of a prepared statement, open between requests (RULES.md
/// D199).
struct Open {
    cursor: Reading,
    /// The row read past the last sent, which showed it had more.
    next: Option<Row>,
    /// The warning its rows raised as it was opened, its completion's once
    /// all are sent.
    warning: Option<SqlState>,
    /// The attributes of the Execute that opened it, its fetches' too.
    attributes: Option<Arc<Attributes>>,
    /// The rows sent so far.
    sent: u64,
    /// Whether the transaction ends as it does.
    ends: bool,
    /// The time of the requests that read it so far (RULES.md D240).
    spent: Timing,
}

impl Open {
    /// `cursor`, just opened, its rows raising `warning`.
    fn new(cursor: Reading, warning: Option<SqlState>) -> Open {
        Open { cursor, next: None, warning, attributes: None, sent: 0, ends: false, spent: Timing::default() }
    }
}

/// What a request's work is, as its completion counts it (RULES.md D197).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Counted {
    /// A statement run, counting its rows as ROW_COUNT gives them, or a
    /// query's.
    Statement,
    /// A cursor's rows fetched, counting the query's so far.
    Fetched,
    /// A copy, counting its rows whatever was granted.
    Copy,
    /// Anything else, counting none.
    Uncounted,
}

/// What a session's requests reach beyond it. The database it is of is
/// what a statement waits on to have applied a commit (`native/position.rs`).
/// The requests running show their attributes (`shown/requests.rs`). Its
/// connection's row lets a debugger find the session it attaches to
/// (RULES.md D1031), and a session served by no connection has none.
#[derive(Clone)]
pub(super) struct Serves {
    pub(super) db: Database,
    pub(super) requests: Arc<Requests>,
    pub(super) present: Option<Present>,
}

/// A connection's session and what it holds between requests. It moves to
/// the worker that runs each request, and back.
pub(super) struct Held {
    pub(super) session: Session,
    statements: HashMap<u32, Prepared>,
    cursors: HashMap<At, Open>,
    /// The cursors its transaction's end closed, not opened or closed
    /// since (`requests/transaction_ends.rs`, RULES.md D3680).
    ended: HashSet<At>,
    copy: Option<Copy>,
    /// What the client was granted (RULES.md D185).
    pub(super) granted: Capabilities,
    /// What it was last told of the session's settings (`native/status.rs`).
    pub(super) status: Status,
    pub(super) serves: Serves,
    /// When the request was read, if its time is told (`requests/timed.rs`).
    arrived: Option<Instant>,
    /// The clock of the statement running, if its time is told.
    clock: Option<timed::Clock>,
    /// The time of a cursor's earlier requests, or a copy's.
    carried: Timing,
    /// \[EXTENSION\] The debugger it is attached as, if it is (RULES.md
    /// D1030).
    pub(super) debugging: Option<Box<Debugging>>,
    /// \[EXTENSION\] Whether the session it debugged ended, so it was
    /// detached, and it has not sent Detach since. Its Detach then
    /// succeeds (RULES.md D2765).
    pub(super) debug_ended: bool,
}

/// Why rows stopped before their end.
enum Cut {
    /// The connection is gone, as a write failed, so nothing more is sent.
    Gone(SqlError),
    /// Fetching failed.
    Failed(SqlError),
}

/// [ISO/IEC 9075:1992 §17.10 GR1] No prepared statement of number `n`.
fn no_statement(n: u32) -> SqlError {
    SqlError::new(Code::Dynamic, format!("[ISO/IEC 9075:1992 §17.10 GR1] there is no prepared statement {n}"))
        .with_state(SqlState::INVALID_STATEMENT_NAME)
}

/// An invalid cursor state (SQLSTATE 24000), told as `msg`.
fn cursor_state(msg: &str) -> SqlError {
    SqlError::new(Code::Cursor, msg)
}

/// The cursor is not open [ISO/IEC 9075:1992 §13.3 GR1, §13.4 GR1].
fn not_open() -> SqlError {
    cursor_state("[ISO/IEC 9075:1992 §13.3 GR1, §13.4 GR1] the cursor is not open")
}

/// The reply that describes `prepared`, statement `n`, to a client
/// granted `granted`. A CALL's carries each `?` with its parameter's mode
/// if `parameter-modes` was granted (RULES.md D978).
fn prepared_reply(n: u32, prepared: &Prepared, granted: Capabilities) -> Reply {
    let called = prepared
        .procedure()
        .filter(|_| granted.has(PARAMETER_MODES))
        .map(|procedure| Called { procedure: procedure.clone(), parameters: prepared.parameters().to_vec() });
    Reply::Prepared { statement: n, parameters: prepared.inputs().to_vec(), columns: described(prepared.columns(), granted), called }
}

/// \[DESIGN\] The columns `of`, each with its declared type only if the
/// client was granted `declared-types` (RULES.md D396). A client that was
/// not so reads them as ever.
fn described(of: &[OutColumn], granted: Capabilities) -> Vec<Column> {
    let declared = granted.has(DECLARED_TYPES);
    of.iter().map(Column::from).map(|c| if declared { c.with_declared() } else { c }).collect()
}

impl Held {
    /// What `session` holds, as it begins, its client granted `granted`.
    pub(super) fn new(session: Session, serves: Serves, granted: Capabilities) -> Held {
        // [DESIGN] Its transactions' garbage is collected once their reply
        // is sent (`Lent::answer`, RULES.md D450).
        session.collect_after_reply(true);
        let (statements, cursors, status) = (HashMap::new(), HashMap::new(), Status::default());
        let (copy, arrived, clock, carried, debugging, debug_ended) = (None, None, None, Timing::default(), None, false);
        let ended = HashSet::new();
        Held { session, statements, cursors, ended, copy, granted, status, serves, arrived, clock, carried, debugging, debug_ended }
    }

    /// Abandons the copy under way, if one is, with everything it did
    /// undone. It is called as the client terminates the session, so a copy
    /// is never committed in part.
    pub(super) fn abandon_copy(&mut self) {
        if let Some(copy) = self.copy.take() {
            // A failed undo has marked its tables damaged (RULES.md D19).
            let _ = copy.end(&self.session, true);
        }
    }

    /// Puts `session` in place of this one's session and gives back the old
    /// one. The new one holds nothing yet, and the client's grants are kept
    /// (RULES.md D189).
    pub(super) fn renew(&mut self, session: Session) -> Session {
        self.cursors.clear();
        self.ended.clear();
        self.statements.clear();
        (self.copy, self.status, self.carried) = (None, Status::default(), Timing::default());
        (self.debugging, self.debug_ended) = (None, false);
        session.collect_after_reply(true);
        mem::replace(&mut self.session, session)
    }

    /// Does `work`, its replies gathered in `out`, within `max_statements`
    /// prepared statements. It is one statement, or each of several in
    /// order.
    ///
    /// # Errors
    ///
    /// A write of replies failed, so the connection is gone, or a copy's
    /// request came out of turn.
    pub(super) fn handle(&mut self, work: Work, out: &mut Outgoing<'_>, max_statements: usize) -> Result<()> {
        if self.copy.is_some() != work.copies() {
            return Err(copy::out_of_turn());
        }
        if let Work::Query { sql, ends, attributes, multi: true } = work {
            return self.several(&sql, ends, attributes.as_ref(), out);
        }
        self.one(work, out, (max_statements, false)).map(drop)
    }

    /// Does `work`, one statement's, and says whether it failed. Its last
    /// reply is gathered after its notices and the settings it changed
    /// (`Held::told`). Another statement's follows it if `more`. The
    /// transaction is ended after it if the request says so (`ended`).
    ///
    /// # Errors
    ///
    /// A write of replies failed, so the connection is gone.
    pub(super) fn one(&mut self, work: Work, out: &mut Outgoing<'_>, (max_statements, more): (usize, bool)) -> Result<bool> {
        self.start();
        self.close_ended();
        let ends = self.ends(&work);
        let counted = Counted::of(&work);
        let attributes = self.attributes(&work);
        let requests = Arc::clone(&self.serves.requests);
        let running = requests.running(attributes.as_ref());
        let served = Arc::clone(&self.session.canceller());
        served.served().set_trace(crate::shown::trace(attributes.as_deref()));
        let mark = out.mark();
        // [DESIGN] The request's commit tells the completion, so the
        // statement leaves its row locks with no wait for what it rests on.
        // The commit's reply waits for that (RULES.md D850).
        let at_end = ends && !more;
        self.session.tell_at_end(at_end);
        let done = self.done(work, out, max_statements);
        self.session.tell_at_end(false);
        served.served().set_trace(None);
        drop(running);
        let last = match done {
            Ok(Some(last)) => last,
            Ok(None) => {
                self.kept();
                return Ok(false);
            }
            Err(Cut::Gone(e)) => return Err(e),
            Err(Cut::Failed(e)) => {
                out.unanswered(mark);
                Reply::Error(Failure::from(&e))
            }
        };
        // Counted before the transaction ends, as the statement left them.
        let last = self.counted(last, counted);
        // A locator sent is valid until the transaction ends, so the
        // transaction is kept. The completion is told now, once what it
        // rests on is durable.
        let last = match (ends && !out.located, at_end) {
            (true, _) => self.ended(last),
            (false, true) => self.settled(last),
            (false, false) => last,
        };
        let last = self.timed(last, counted);
        let last = self.finished(last, more);
        let last = self.told(last, out);
        let failed = matches!(last, Reply::Error(_));
        out.gathered.push(last);
        Ok(failed)
    }

    /// Whether the transaction ends with `work`.
    fn ends(&self, work: &Work) -> bool {
        match work {
            Work::Query { ends, .. } => *ends,
            // A scrollable cursor ends it at its Close alone (RULES.md D3533).
            Work::Execute { ends, scroll, at, .. } => *ends && !(*scroll && self.statements.get(&at.0).is_some_and(Prepared::is_query)),
            Work::CopyEnd(_) => self.copy.as_ref().is_some_and(Copy::ends),
            Work::Fetch(at, _) => self.cursors.get(at).is_some_and(|open| open.ends && !open.cursor.scrolls()),
            Work::Close(at) => self.cursors.get(at).is_some_and(|open| open.ends),
            Work::Prepare(..)
            | Work::Deallocate(_)
            | Work::Lob(_)
            | Work::Describe(_)
            | Work::CopyIn { .. }
            | Work::CopyData(_)
            | Work::CopyColumns(_)
            | Work::Debug(_) => false,
        }
    }

    /// The attributes `work` runs with. They are its own, or those of the
    /// Execute that opened the cursor it fetches from.
    fn attributes(&self, work: &Work) -> Option<Arc<Attributes>> {
        match work {
            Work::Query { attributes, .. } | Work::Execute { attributes, .. } => attributes.clone(),
            Work::Fetch(at, _) => self.cursors.get(at).and_then(|open| open.attributes.clone()),
            Work::Prepare(..)
            | Work::Close(_)
            | Work::Deallocate(_)
            | Work::Lob(_)
            | Work::Describe(_)
            | Work::CopyIn { .. }
            | Work::CopyData(_)
            | Work::CopyColumns(_)
            | Work::CopyEnd(_)
            | Work::Debug(_) => None,
        }
    }

    /// Does `work` and gives its last reply, none if it has none.
    fn done(&mut self, work: Work, out: &mut Outgoing<'_>, max_statements: usize) -> std::result::Result<Option<Reply>, Cut> {
        let failed = Cut::Failed;
        match work {
            Work::Query { sql, .. } => {
                super::position::applied(&self.session, &self.serves.db, Some(&sql)).map_err(failed)?;
                self.direct(&sql, out).map(Some)
            }
            Work::Prepare(n, sql) => self.prepare(n, &sql, max_statements).map(Some).map_err(failed),
            Work::Execute { at, values, rows, attributes, ends, scroll } => {
                super::position::applied(&self.session, &self.serves.db, None).map_err(failed)?;
                let ends = ends && self.granted.has(turborel_protocol::capability::FETCH_ENDS);
                self.execute(at, &values, (rows, out), (attributes, ends, scroll))
            }
            Work::Fetch(at, moved) => {
                // [§17.15 GR1, §13.3 GR1]
                let open = self.taken(at).map_err(Cut::Failed)?;
                self.moved(at, open, moved, out)
            }
            Work::Close(at) => {
                // [§17.16 GR1, §13.4 GR1]
                let closed = self.closed(at);
                closed.map(|_| Some(Reply::Complete(Completion::Success.into()))).map_err(failed)
            }
            Work::Deallocate(n) => self.deallocate(n).map(|()| Some(Reply::Complete(Completion::Success.into()))).map_err(failed),
            Work::Lob(request) => self.lob(request).map(Some).map_err(failed),
            Work::Describe(what) => self.describe(what).map(Some).map_err(failed),
            Work::Debug(request) => self.debug(request).map(Some).map_err(failed),
            Work::CopyIn { table, columns, ends } => {
                self.copy = Some(Copy::begin(&self.session, (&table, &columns), ends));
                Ok(None)
            }
            Work::CopyData(rows) => {
                if let Some(copy) = self.copy.as_mut() {
                    copy.rows(&self.session, rows);
                }
                Ok(None)
            }
            Work::CopyColumns(lanes) => {
                if let Some(copy) = self.copy.as_mut() {
                    copy.columns(&self.session, &lanes);
                }
                Ok(None)
            }
            Work::CopyEnd(abandon) => {
                let copy = self.copy.take().ok_or_else(|| Cut::Gone(copy::out_of_turn()))?;
                copy.end(&self.session, abandon).map(|c| Some(Reply::Complete(c))).map_err(failed)
            }
        }
    }

    /// Runs `sql` directly. Its rows follow their Description, and then
    /// comes its completion.
    fn direct(&mut self, sql: &str, out: &mut Outgoing<'_>) -> std::result::Result<Reply, Cut> {
        match self.session.direct(sql).map_err(Cut::Failed)? {
            Direct::Done(completion) => Ok(Reply::Complete(completion.into())),
            Direct::Rows(cursor) => {
                let mut open = Open::new(Reading::Forward(cursor), self.session.warning());
                describe(&open.cursor, self.granted, out);
                send_rows(&self.session, &mut open, 0, out).map(|ended| ended.reply())
            }
        }
    }

    /// \[DESIGN\] Describes a prepared statement's parameters and columns,
    /// or an open cursor's columns (RULES.md D188).
    fn describe(&self, what: Described) -> Result<Reply> {
        match what {
            Described::Statement(n) => self.statements.get(&n).map(|p| prepared_reply(n, p, self.granted)).ok_or_else(|| no_statement(n)),
            Described::Cursor { statement, cursor } => {
                let open = self.cursors.get(&(statement, cursor)).ok_or_else(not_open)?;
                Ok(Reply::Description(described(open.cursor.columns(), self.granted)))
            }
        }
    }

    /// [§17.7] Destroys statement `n`. It fails with SQLSTATE 26000 if
    /// there is none \[GR1\], and 24000 if its cursor is open \[GR2\].
    fn deallocate(&mut self, n: u32) -> Result<()> {
        if self.cursors.keys().any(|(statement, _)| *statement == n) {
            return Err(cursor_state("[ISO/IEC 9075:1992 §17.7 GR2] a cursor of the statement is open: close it first"));
        }
        self.ended.retain(|(statement, _)| *statement != n);
        self.statements.remove(&n).map(drop).ok_or_else(|| no_statement(n))
    }

    /// [§17.6] Prepares `sql` as statement `n`, destroying any it had of
    /// that number \[GR6\]. A connection holds at most `max_statements` at
    /// once.
    fn prepare(&mut self, n: u32, sql: &str, max_statements: usize) -> Result<Reply> {
        if self.statements.contains_key(&n) {
            self.deallocate(n)?;
        } else if self.statements.len() >= max_statements {
            let msg = format!("[DESIGN] a connection holds at most {max_statements} prepared statements (SERVER.MAX_STATEMENTS)");
            return Err(SqlError::new(Code::Resources, msg));
        }
        let prepared = self.session.prepare(sql)?;
        let reply = prepared_reply(n, &prepared, self.granted);
        self.statements.insert(n, prepared);
        Ok(reply)
    }

    /// [§17.10, §17.14] Executes statement `at.0` with `values`. A query's
    /// cursor is opened as `at.1` with `attributes`, scrollable if `scroll`,
    /// and the transaction ends as it does if `ends`. At most `rows` of it
    /// are sent, of the columns Prepared gave, with no Description. A CALL's
    /// output dynamic parameters are sent as a row of those columns before
    /// its Complete.
    fn execute(
        &mut self,
        at: At,
        values: &[Value],
        (rows, out): (u32, &mut Outgoing<'_>),
        (attributes, ends, scroll): (Option<Arc<Attributes>>, bool, bool),
    ) -> std::result::Result<Option<Reply>, Cut> {
        let prepared = self.statements.get(&at.0).ok_or_else(|| Cut::Failed(no_statement(at.0)))?;
        if !prepared.is_query() {
            let (done, outputs) = self.session.execute_prepared_out(prepared, values).map_err(Cut::Failed)?;
            // [ISO/IEC 9075-2:2023 §20.7 GR7a] A CALL's output dynamic
            // parameters go as a row of the columns Prepared gave.
            if prepared.has_outputs() {
                let row = super::lobs::placed_row(&self.session, outputs, out.inline, &mut out.located).map_err(Cut::Failed)?;
                out.rows(&mut vec![row]);
            }
            return Ok(Some(Reply::Complete(done.into())));
        }
        // [§17.14 GR6, §13.2 GR1]
        if self.cursors.contains_key(&at) {
            return Err(Cut::Failed(cursor_state("[ISO/IEC 9075:1992 §13.2 GR1] the cursor is open")));
        }
        let cursor = self.session.open_prepared(prepared, values).map_err(Cut::Failed)?;
        let warning = self.session.warning();
        let cursor = self.reading(cursor, scroll).map_err(Cut::Failed)?;
        self.ended.remove(&at);
        self.moved(at, Open { attributes, ends, ..Open::new(cursor, warning) }, (rows, Orientation::Next), out)
    }

    /// Sends at most `rows` rows of `open`, the cursor `at`. It is kept open
    /// if it has more, and closed once all are sent.
    fn sent(&mut self, at: At, mut open: Open, (rows, out): (u32, &mut Outgoing<'_>)) -> std::result::Result<Option<Reply>, Cut> {
        let ended = send_rows(&self.session, &mut open, rows, out)?;
        if let Ended::More = ended {
            open.spent = self.so_far().map_or(open.spent, |t| open.spent.plus(t));
            self.cursors.insert(at, open);
        } else {
            self.carried = open.spent;
        }
        Ok(Some(ended.reply()))
    }
}

/// How rows sent ended.
enum Ended {
    /// The cursor has more.
    More,
    /// It has no more. This holds how many were sent so far [ISO/IEC
    /// 9075:1992 §20.2 GR3], whether this request sent any, and the warning
    /// its rows raised, if any.
    Done(u64, bool, Option<SqlState>),
}

impl Ended {
    /// The reply that says so. Where rows were sent, it is a completion with
    /// the warning, if any [ISO/IEC 9075:1992 §3.3.4.1].
    fn reply(&self) -> Reply {
        match self {
            Ended::More => Reply::Suspended,
            Ended::Done(all, true, warning) => {
                Reply::Complete(Completed { rows: Some(*all), ..Completion::Success.warned(*warning).into() })
            }
            Ended::Done(all, false, _) => Reply::Complete(Completed { rows: Some(*all), ..Completion::NoData.into() }),
        }
    }
}

/// Gathers the columns of `cursor`'s rows, as a client granted `granted`
/// is told them.
fn describe(cursor: &Reading, granted: Capabilities, out: &mut Outgoing<'_>) {
    out.gathered.push(Reply::Description(described(cursor.columns(), granted)));
}

/// Gathers at most `limit` rows of `open`, all if 0, sent ahead in batches
/// of about `out`'s bytes, each large object placed for `session`
/// (`native/lobs.rs`). It reads one row past them, to tell if it has more.
fn send_rows(session: &Session, open: &mut Open, limit: u32, out: &mut Outgoing<'_>) -> std::result::Result<Ended, Cut> {
    let limit = if limit == 0 { usize::MAX } else { usize::try_from(limit).unwrap_or(usize::MAX) };
    let (mut sent, mut rows, mut bytes): (usize, Vec<Row>, usize) = (0, Vec::new(), 0);
    loop {
        let row = match open.next.take() {
            Some(row) => Some(row),
            None => open.cursor.fetch(Orientation::Next).map_err(Cut::Failed)?,
        };
        let Some(row) = row else { break };
        if sent == limit {
            open.next = Some(row);
            out.rows(&mut rows);
            return Ok(Ended::More);
        }
        sent = sent.saturating_add(1);
        open.sent = open.sent.saturating_add(1);
        let row = super::lobs::placed_row(session, row, out.inline, &mut out.located).map_err(Cut::Failed)?;
        bytes = bytes.saturating_add(row_size(&row));
        rows.push(row);
        if bytes >= out.batch {
            out.rows(&mut rows);
            out.send()?;
            bytes = 0;
        }
    }
    out.rows(&mut rows);
    Ok(Ended::Done(open.sent, sent > 0, open.warning))
}

#[cfg(test)]
mod tests;
