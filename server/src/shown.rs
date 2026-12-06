//! \[DESIGN\] What the server shows of itself (RULES.md D42, D55). It
//! registers four system tables with the database it serves, beside the
//! database's own.
//!
//! * INFORMATION_SCHEMA.CONNECTIONS has a row for each connection served,
//!   by its number. It shows its user once authenticated, where it came
//!   from, whether it is secure, and whether it is logging in, idle or
//!   running a statement. It shows the application its client named, and
//!   what its session does now (`shown/activity.rs`, RULES.md D520), and
//!   its user's limits (RULES.md D1485). A login past its user's
//!   CONNECTION LIMIT is refused as it is shown authenticated. The
//!   database's owner, and a user granted the role MONITOR the owner
//!   created, see every connection. A holder of USER_ADMIN sees its own
//!   and those of the users it manages (RULES.md D2747). Any other user
//!   sees its own.
//! * INFORMATION_SCHEMA.CONNECTION_ATTRIBUTES has the attributes each
//!   connection's client gave in Hello (`shown/attributes.rs`, RULES.md
//!   D191).
//! * INFORMATION_SCHEMA.SERVER has one row of counts, for the owner and a
//!   holder of MONITOR (`shown/server.rs`). Its REFUSED counts the
//!   connections refused past SERVER.MAX_CONNECTIONS or their user's
//!   CONNECTION LIMIT.
//! * CONNECTIONS and SERVER show the bytes each connection's wire received
//!   and sent (`shown/traffic.rs`, RULES.md D1488).
//! * INFORMATION_SCHEMA.STATEMENT_PROGRESS has a row for each node of each
//!   statement running that counts its rows done, with the rows estimated
//!   (`shown/progress.rs`, RULES.md D2641), seen as CONNECTIONS is.
//!
//! A server not serving shows no connections, and counts of none.
//!
//! An operator ends a connection by its ID (`Operator::end`). What it runs
//! is canceled, as a client's cancel does (RULES.md D44). It is closed
//! once that has stopped, and its session rolled back.

mod activity;
mod attributes;
mod moved;
mod progress;
mod requests;
mod server;
mod traffic;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};

use tokio::sync::watch;

use turborel::catalog::ColumnDesc;
use turborel::db::{ConnectionUser, ServedConnections};
use turborel::error::{Code, Result, SqlError, SqlState};
use turborel::storage::Row;
use turborel::system::{Seen, SystemTable};
use turborel::txn::Stop;
use turborel::value::{BIGINT_PRECISION, CharUnits, DataType, Decimal, Spelled, Value};

use crate::auth::Peer;
use crate::tls::Tls;

pub(crate) use activity::{time, time_column};
pub(crate) use attributes::ConnectionAttributes;
use attributes::application;
pub(crate) use progress::StatementProgress;
pub(crate) use requests::{QueryAttribute, Requests, trace};
pub(crate) use server::Server;
pub(crate) use traffic::Traffic;

/// The states of a connection, as CONNECTIONS names them, for logging in,
/// idle and running a statement. A state is kept as its place here.
const STATES: [&str; 3] = ["LOGIN", "IDLE", "RUNNING"];
/// Of `STATES`, the place of idle and of running.
const IDLE: u8 = 1;
const RUNNING: u8 = 2;
/// [ISO/IEC 9075:1992 §5.2 SR8] The length of USER_NAME, an identifier's
/// longest.
const NAME_LENGTH: u32 = 128;
/// \[DESIGN\] The length of PEER, room for any address and port, or a
/// socket's path.
const PEER_LENGTH: u32 = 128;
/// The words of SECURE, and its length, the longer's.
const YES: &str = "YES";
const NO: &str = "NO";
const SECURE_LENGTH: u32 = 3;
/// The length of STATE, its longest word's, RUNNING.
const STATE_LENGTH: u32 = 7;
/// The name the server's connections go by in diagnostics.
const SERVED: &str = "server";

/// The state at `place` of `STATES`.
fn state(place: &AtomicU8) -> &'static str {
    STATES.get(usize::from(place.load(Ordering::Relaxed))).copied().unwrap_or_default()
}

/// What the server shows, its connections and its counts.
#[derive(Default)]
pub(crate) struct Shown {
    next: AtomicU64,
    connections: Mutex<BTreeMap<u64, Entry>>,
    /// Workers running a statement.
    pub(crate) busy: AtomicU64,
    /// Statements waiting for a worker.
    pub(crate) waiting: AtomicU64,
    /// Connections refused past SERVER.MAX_CONNECTIONS or their user's
    /// CONNECTION LIMIT, told why.
    pub(crate) refused: AtomicU64,
    /// Connections closed at once past the refusals in flight.
    pub(crate) closed: AtomicU64,
    /// \[DESIGN\] Logins refused as the budget could not hold their
    /// connections' charges, counted in `refused` too (RULES.md D3910).
    pub(crate) over_memory: AtomicU64,
    /// The attributes of the requests running (`shown/requests.rs`).
    pub(crate) requests: Arc<Requests>,
    /// \[EXTENSION\] The bytes of the connections closed (RULES.md D1488).
    closed_traffic: Traffic,
    /// \[EXTENSION\] When its counts began, as it was made, by the system's
    /// clock (RULES.md D2551).
    pub(crate) started: turborel::system::Since,
    /// \[EXTENSION\] The TLS of the listeners its database's settings name,
    /// as it serves, whose client authorities SERVER shows (RULES.md D3525).
    /// It is held weakly, as the TLS holds the database that holds this.
    pub(crate) tls: OnceLock<Weak<Tls>>,
}

/// One more of a count of the server's, while it is held.
pub(crate) struct Counted(Arc<Shown>, fn(&Shown) -> &AtomicU64);

impl Counted {
    /// One more of the count `which` of `shown`.
    pub(crate) fn of(shown: &Arc<Shown>, which: fn(&Shown) -> &AtomicU64) -> Counted {
        which(shown).fetch_add(1, Ordering::Relaxed);
        Counted(Arc::clone(shown), which)
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        (self.1)(&self.0).fetch_sub(1, Ordering::Relaxed);
    }
}

/// A connection, as CONNECTIONS shows it.
#[derive(Clone)]
struct Entry {
    user: Option<String>,
    peer: String,
    secure: bool,
    /// Its state, as a place of `STATES`, shared with its `Present`, which
    /// sets it with no lock as each statement runs and ends (RULES.md
    /// D815).
    state: Arc<AtomicU8>,
    /// What tells its connection to end.
    end: Arc<watch::Sender<bool>>,
    /// What cancels its session's statements, once it has one.
    stop: Option<Arc<Stop>>,
    /// The attributes its client gave in Hello (RULES.md D191).
    attributes: Arc<turborel_protocol::Attributes>,
    /// Whether a request of it waits for a worker, shared with its
    /// `Present`, which sets it with no lock.
    queued: Arc<AtomicBool>,
    /// \[EXTENSION\] The bytes its wire received and sent, shared with its
    /// `Present`, whose wire counts them with no lock (RULES.md D1488).
    traffic: Arc<Traffic>,
}

/// \[DESIGN\] A connection's row of CONNECTIONS, while it is served. What
/// serves it says who logged in and whether a statement runs. The row goes
/// with its `Listed`, which the connection's stream holds, so it goes
/// before its client can see the connection closed (`holding.rs`). It is
/// cloned for the worker running a statement, to say so.
#[derive(Clone)]
pub struct Present {
    shown: Arc<Shown>,
    id: u64,
    ended: watch::Receiver<bool>,
    /// Whether a request of it waits for a worker.
    queued: Arc<AtomicBool>,
    /// Its state, as its row's.
    state: Arc<AtomicU8>,
    /// The bytes its wire received and sent, as its row's.
    traffic: Arc<Traffic>,
}

impl Shown {
    /// The row of a connection taken from `peer`, logging in. It goes as the
    /// `Listed` is dropped.
    pub(crate) fn connected(self: &Arc<Self>, peer: &Peer) -> (Present, Listed) {
        let id = self.next.fetch_add(1, Ordering::Relaxed).saturating_add(1);
        let (end, ended) = watch::channel(false);
        let entry = Entry {
            user: None,
            peer: peer.name(),
            secure: peer.secure,
            state: Arc::default(),
            end: Arc::new(end),
            stop: None,
            attributes: Arc::default(),
            queued: Arc::default(),
            traffic: Arc::default(),
        };
        let (queued, state, traffic) = (Arc::clone(&entry.queued), Arc::clone(&entry.state), Arc::clone(&entry.traffic));
        self.locked().insert(id, entry);
        (Present { shown: Arc::clone(self), id, ended, queued, state, traffic }, Listed { shown: Arc::clone(self), id })
    }

    /// Takes the row of the connection `id` out, its bytes added to those
    /// of the connections closed (RULES.md D1488).
    fn remove(&self, id: u64) {
        let gone = self.locked().remove(&id);
        if let Some(entry) = gone {
            self.closed_traffic.add(&entry.traffic);
        }
    }

    /// Cancels what the connection `id` runs. False if it is not served.
    fn cancel(&self, id: u64) -> bool {
        let Some(stop) = self.locked().get(&id).map(|e| e.stop.clone()) else { return false };
        if let Some(stop) = stop {
            stop.cancel();
        }
        true
    }

    /// Ends the connection `id`, and cancels what it runs. False if it is
    /// not served.
    fn end(&self, id: u64) -> bool {
        let Some((end, stop)) = self.locked().get(&id).map(|e| (Arc::clone(&e.end), e.stop.clone())) else { return false };
        // Its connection may have gone since, and then there is nothing to
        // end.
        let _ = end.send(true);
        if let Some(stop) = stop {
            stop.cancel();
        }
        true
    }

    fn locked(&self) -> std::sync::MutexGuard<'_, BTreeMap<u64, Entry>> {
        // Each row is replaced whole, so a lock a panic poisoned is whole.
        self.connections.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Present {
    /// Takes its row out now, before its client is told why it closes. So a
    /// client that reads that it closed never finds it listed after
    /// (RULES.md D42). The `Listed` then has nothing left to take out.
    pub fn unlisted(&self) {
        self.shown.remove(self.id);
    }

    /// Its user, `user`, authenticated, so it is idle from now. It is
    /// refused if `most`, the user's CONNECTION LIMIT, is given and the
    /// user's other connections hold as many (RULES.md D1486). The count
    /// and the user are set under one lock, so two logins of one user never
    /// both pass a limit of one more.
    ///
    /// # Errors
    ///
    /// SQLSTATE 08004 past the user's CONNECTION LIMIT, counted refused.
    pub fn authenticated(&self, user: &str, most: Option<u32>) -> Result<()> {
        let mut rows = self.shown.locked();
        if let Some(most) = most {
            let held = rows.iter().filter(|(id, e)| **id != self.id && e.user.as_deref() == Some(user)).count();
            if held >= usize::try_from(most).unwrap_or(usize::MAX) {
                drop(rows);
                self.shown.refused.fetch_add(1, Ordering::Relaxed);
                return Err(too_many_of(user, most));
            }
        }
        if let Some(entry) = rows.get_mut(&self.id) {
            entry.user = Some(user.to_owned());
            entry.state.store(IDLE, Ordering::Relaxed);
        }
        Ok(())
    }

    /// \[DESIGN\] The attributes its client gave in Hello, `attributes`
    /// (RULES.md D191).
    pub fn attributed(&self, attributes: turborel_protocol::Attributes) {
        if let Some(entry) = self.shown.locked().get_mut(&self.id) {
            entry.attributes = Arc::new(attributes);
        }
    }

    /// What cancels its session's statements, `stop`, so an operator ending
    /// it stops what it runs.
    pub fn stoppable(&self, stop: Arc<Stop>) {
        if let Some(entry) = self.shown.locked().get_mut(&self.id) {
            entry.stop = Some(stop);
        }
    }

    /// Cancels what its session runs, if anything, as an operator ending it
    /// does while it waits for its statement to stop.
    pub fn cancel(&self) {
        let stop = self.shown.locked().get(&self.id).and_then(|e| e.stop.clone());
        if let Some(stop) = stop {
            stop.cancel();
        }
    }

    /// What says whether an operator ended the connection, to be read
    /// where nothing waits on it.
    pub fn watching(&self) -> watch::Receiver<bool> {
        self.ended.clone()
    }

    /// Whether an operator ended the connection (`Operator::end`), as it
    /// stands now. It is read with no wait, so the runtime defers nothing
    /// of it.
    pub fn is_ended(&self) -> bool {
        *self.ended.borrow()
    }

    /// Done once an operator ends the connection (`Operator::end`).
    pub async fn ended(&self) {
        let mut ended = self.ended.clone();
        // An error means the row is gone. It is not served, so it is ended
        // too.
        let _ = ended.wait_for(|e| *e).await;
    }

    /// Sets whether a statement of it runs now, which ends its wait for a
    /// worker.
    pub fn running(&self, running: bool) {
        self.state.store(if running { RUNNING } else { IDLE }, Ordering::Relaxed);
        self.queued.store(false, Ordering::Relaxed);
    }

    /// \[DESIGN\] A request of it waits for a worker (RULES.md D520),
    /// until it runs.
    pub fn queued(&self) {
        self.queued.store(true, Ordering::Relaxed);
    }

    /// \[EXTENSION\] What counts the bytes its wire receives and sends
    /// (RULES.md D1488).
    pub(crate) fn traffic(&self) -> Arc<Traffic> {
        Arc::clone(&self.traffic)
    }

    /// \[EXTENSION\] Its ID, as CONNECTIONS shows it, which a debugger
    /// attaches to it by (RULES.md D1031).
    pub(crate) fn id(&self) -> u64 {
        self.id
    }

    /// \[EXTENSION\] The user and the session's `Stop` of the connection
    /// `id`, once it has a session (RULES.md D1031). None if it is not
    /// served or still logging in.
    pub(crate) fn session_of(&self, id: u64) -> Option<(Option<String>, Arc<Stop>)> {
        let rows = self.shown.locked();
        let entry = rows.get(&id)?;
        Some((entry.user.clone(), Arc::clone(entry.stop.as_ref()?)))
    }
}

/// A connection's row of CONNECTIONS, removed as it is dropped.
pub(crate) struct Listed {
    shown: Arc<Shown>,
    id: u64,
}

impl Drop for Listed {
    fn drop(&mut self) {
        self.shown.remove(self.id);
    }
}

/// \[DESIGN\] What ends a server's connections at an operator's word,
/// each by its ID in INFORMATION_SCHEMA.CONNECTIONS (`Server::operator`).
#[derive(Clone)]
pub struct Operator(Arc<Shown>);

impl Operator {
    /// What ends the connections `shown` shows.
    pub(crate) fn of(shown: &Arc<Shown>) -> Operator {
        Operator(Arc::clone(shown))
    }

    /// Ends the connection `id`. The statement it runs, if any, is canceled
    /// (SQLCODE -920). It is closed and told so (SQLSTATE 08006). Its
    /// session is rolled back, as one lost is [ISO/IEC 9075:1992 §20.1
    /// GR2a]. False if no connection of that ID is served.
    pub fn end(&self, id: u64) -> bool {
        self.0.end(id)
    }

    /// Cancels the statement the connection `id` runs, if one runs
    /// (SQLCODE -920), as its client's cancel does (RULES.md D44). Its
    /// session goes on. False if no connection of that ID is served.
    pub fn cancel(&self, id: u64) -> bool {
        self.0.cancel(id)
    }

    /// The IDs of the connections served, and their users once
    /// authenticated, in order of ID.
    pub fn connections(&self) -> Vec<(u64, Option<String>)> {
        self.0.locked().iter().map(|(id, e)| (*id, e.user.clone())).collect()
    }
}

/// \[EXTENSION\] END CONNECTION and CANCEL CONNECTION reach the server's
/// connections through it (RULES.md D42).
impl ServedConnections for Operator {
    fn name(&self) -> &'static str {
        SERVED
    }

    fn end(&self, id: u64) -> bool {
        Operator::end(self, id)
    }

    fn cancel(&self, id: u64) -> bool {
        Operator::cancel(self, id)
    }

    /// \[EXTENSION\] So a holder of USER_ADMIN ends the connections of the
    /// users it manages alone (RULES.md D2746).
    fn user_of(&self, id: u64) -> ConnectionUser {
        match self.0.locked().get(&id) {
            None => ConnectionUser::Untold,
            Some(e) => e.user.clone().map_or(ConnectionUser::LoggingIn, ConnectionUser::User),
        }
    }
}

/// \[EXTENSION\] The refusal of a login past its user's CONNECTION LIMIT
/// (SQLSTATE 08004), as one past SERVER.MAX_CONNECTIONS is refused
/// (RULES.md D1486).
fn too_many_of(user: &str, most: u32) -> SqlError {
    let msg = format!("[EXTENSION] RULES.md D1486: the user {user} holds as many connections as its CONNECTION LIMIT, {most}, allows");
    SqlError::new(Code::Connection, msg).with_state(SqlState::CONNECTION_REJECTED)
}

/// A count, as a column holds it.
pub(crate) fn count(n: u64) -> Value {
    Value::Exact(Decimal::new(i128::from(n), 0))
}

/// A column of counts, named `name`.
pub(crate) fn counted(name: &str) -> ColumnDesc {
    let data_type = DataType::Exact { precision: BIGINT_PRECISION, scale: 0, spelled: Spelled::Numeric };
    ColumnDesc { name: name.to_owned(), data_type, not_null: true, default: None, domain: None, collation: None, generated: None }
}

/// A column of counts, named `name`, which may be null.
pub(crate) fn counted_or_null(name: &str) -> ColumnDesc {
    ColumnDesc { not_null: false, ..counted(name) }
}

/// A column of text of at most `length` characters, named `name`.
pub(crate) fn text(name: &str, length: u32, not_null: bool) -> ColumnDesc {
    ColumnDesc {
        name: name.to_owned(),
        data_type: DataType::Varying { length, units: CharUnits::Characters },
        not_null,
        default: None,
        domain: None,
        collation: None,
        generated: None,
    }
}

/// \[EXTENSION\] INFORMATION_SCHEMA.CONNECTIONS.
pub(crate) struct Connections(pub(crate) Arc<Shown>);

impl SystemTable for Connections {
    fn name(&self) -> &'static str {
        "CONNECTIONS"
    }

    fn columns(&self) -> Vec<ColumnDesc> {
        let application = text("APPLICATION", attributes::value_length(), false);
        let mut columns = vec![
            counted("ID"),
            text("USER_NAME", NAME_LENGTH, false),
            text("PEER", PEER_LENGTH, true),
            text("SECURE", SECURE_LENGTH, true),
            text("STATE", STATE_LENGTH, true),
            application,
        ];
        columns.extend(activity::columns());
        columns.extend([counted("BYTES_RECEIVED"), counted("BYTES_SENT")]);
        // [EXTENSION] Its user's limits, null where it has none (RULES.md D1485).
        columns.extend(["CONNECTION_LIMIT", "STATEMENT_LIMIT", "WORKER_LIMIT"].map(counted_or_null));
        columns
    }

    fn rows(&self, seen: &Seen<'_>) -> Result<Vec<Row>> {
        let every = seen.may_monitor();
        let yes = |is: bool| Value::Char(if is { YES } else { NO }.into());
        let rows = self.0.locked().clone();
        let holders = activity::holders(rows.iter().filter_map(|(id, e)| e.stop.as_deref().map(|s| (*id, s))));
        Ok(rows
            .into_iter()
            // [EXTENSION] A holder of USER_ADMIN sees the connections of the
            // users it manages too (RULES.md D2747).
            .filter(|(_, e)| every || e.user.as_deref().is_some_and(|u| u == seen.auth || seen.manages(u)))
            .map(|(id, e)| {
                let doing = activity::Doing {
                    stop: e.stop.as_deref(),
                    running: e.state.load(Ordering::Relaxed) == RUNNING,
                    queued: e.queued.load(Ordering::Relaxed),
                };
                let user = e.user.clone();
                let mut row = vec![
                    count(id),
                    e.user.map_or(Value::Null, |s| Value::Char(s.into())),
                    Value::Char(e.peer.into()),
                    yes(e.secure),
                    Value::Char(state(&e.state).into()),
                    application(&e.attributes),
                ];
                row.extend(activity::values(&doing, &holders));
                let (received, sent) = e.traffic.now();
                row.extend([count(received), count(sent)]);
                let limits = user.as_deref().map(|u| seen.user_limits(u)).unwrap_or_default();
                let limit = |most: Option<u32>| most.map_or(Value::Null, |n| count(u64::from(n)));
                row.extend([limit(limits.connections), limit(limits.statements), limit(limits.workers)]);
                row
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D55. A connection taken is shown logging
    /// in, from where it came, with a Unix socket's or a named pipe's as
    /// local. It is idle once authenticated, and running as a statement
    /// runs. Its row goes as its `Listed` does, not with what serves it.
    #[test]
    fn a_connection_is_shown_while_it_is_served() {
        let shown = Arc::new(Shown::default());
        let (present, kept) = shown.connected(&Peer::local());
        let row = |of: &Shown| of.locked().values().next().map(|e| (e.user.clone(), e.peer.clone(), e.secure, state(&e.state)));
        assert_eq!(row(&shown), Some((None, "local".to_owned(), true, "LOGIN")));
        present.authenticated("ANN", None).unwrap();
        assert_eq!(row(&shown).map(|r| (r.0, r.3)), Some((Some("ANN".to_owned()), "IDLE")));
        present.running(true);
        assert_eq!(row(&shown).map(|r| r.3), Some("RUNNING"));
        present.running(false);
        assert_eq!(row(&shown).map(|r| r.3), Some("IDLE"));
        drop(present);
        assert_eq!(row(&shown).map(|r| r.3), Some("IDLE"), "kept by its row");
        drop(kept);
        assert_eq!(shown.locked().len(), 0, "gone");
    }

    /// Verifies: [DESIGN] RULES.md D42. An operator ends a connection by its
    /// ID, and its connection hears it as soon as it waits. An ID of none
    /// served ends nothing. The connections are listed by ID, with their
    /// users once authenticated.
    #[test]
    fn an_operator_ends_a_connection_by_its_id() {
        let shown = Arc::new(Shown::default());
        let operator = Operator::of(&shown);
        let (present, row) = shown.connected(&Peer::local());
        present.authenticated("ANN", None).unwrap();
        present.stoppable(Arc::new(Stop::default()));
        let (other, _other_row) = shown.connected(&Peer::local());
        assert_eq!(operator.connections(), [(1, Some("ANN".to_owned())), (2, None)]);
        assert!(!operator.end(9), "none served");
        assert!(operator.end(1));
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        runtime.block_on(present.ended());
        assert!(!*other.ended.borrow(), "the other goes on");
        drop((present, row));
        assert_eq!(operator.connections(), [(2, None)]);
    }
}
