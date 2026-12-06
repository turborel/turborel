//! \[DESIGN\] The server (RULES.md D42). Listeners take connections, and a
//! `Protocol` plug-in serves each on the services the server shares. They
//! are the database, its authenticators, and a bounded pool of workers that
//! run statements. Threads doing I/O never run one, as a statement may wait
//! for a lock, a page or a sync. It runs on a worker, and the workers'
//! number caps how many run at once.
//!
//! Its limits are the database's settings (`settings.rs`), read as they
//! are needed, so a change takes effect without a restart.
//!
//! The server stops when told. No connection is taken after that, each
//! connection finishes the statement it runs and is closed, and `serve`
//! returns once every one is. The database is then the caller's to close.
//! Past SERVER.SHUTDOWN_TIMEOUT_MS, or told to stop again, it hurries. The
//! statements its sessions run are canceled (RULES.md D44), and every wait
//! on a client ends, so each connection is closed, its session rolled back.
//!
//! It tells what it does (`told.rs`). It tells where it listens, that it
//! stops or hurries, accepts that failed, TLS and logins that failed, and
//! connections refused past SERVER.MAX_CONNECTIONS.
//!
//! It serves other databases beside its default, each with services of
//! its own (`services.rs`, `databases.rs`, RULES.md D1551). Its listeners,
//! its limit of connections and its stopping are the default's, and so the
//! server's.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use tokio::task::JoinSet;
use turborel::db::Database;
use turborel::diagnostics::Event;
use turborel::error::{Code, Result, SqlError, SqlState};
use turborel_protocol::broken;

pub use crate::cancels::Registered;
pub use crate::limit::Permit;
pub(crate) use closed::{IDLE_WAITING, hurrying, went_past};
pub use services::Services;

mod closed;
mod services;
mod stage;

use services::Shared;
use stage::Stage;

use crate::auth::{Authenticator, Peer};
use crate::databases::{Databases, Opener, Served};
use crate::holding::{Hold, Holding};
use crate::limit::{Held, Limit};
use crate::logins::Logins;
use crate::settings::{MAX_CONNECTIONS, MAX_REFUSALS, SHUTDOWN_TIMEOUT_MS};
use crate::settings::{count, millis};
use crate::shown::{Operator, Present, Shown};
use crate::tls::{Handshaken, Secured, Tls, Unsecured};
use crate::told::Throttle;
use crate::transport::{Listener, Transport};

/// \[DESIGN\] How long a listener waits after failing to accept, so a
/// failure that lasts, such as running out of file descriptors, does not
/// keep a thread busy. It is fixed, not a setting (RULES.md D36), as it
/// answers a failure of the system's, which no work of the server's tunes.
const ACCEPT_BACKOFF: Duration = Duration::from_millis(100);

/// \[DESIGN\] How often a server hurrying cancels its sessions' statements
/// again, so one begun as it hurried is canceled too.
const RECANCEL: Duration = Duration::from_millis(100);

/// A connection's place. Under SERVER.MAX_CONNECTIONS it is served, and
/// among the refusals in flight it is refused.
enum Place {
    Served(Held),
    Refused(Held),
}

/// The place of a connection taken, under `most` of `connections` or else
/// among `refusing` refusals in flight (SERVER.MAX_REFUSALS), if it has one.
fn place(connections: &Arc<Limit>, refusals: &Arc<Limit>, (most, refusing): (usize, usize)) -> Option<Place> {
    connections.try_take(most).map(Place::Served).or_else(|| refusals.try_take(refusing).map(Place::Refused))
}

/// What a `Protocol` returns.
pub type Serving = Pin<Box<dyn Future<Output = ()> + Send>>;

/// \[DESIGN\] A wire protocol, an extension point (RULES.md D39, D42), so
/// more than one can serve the same database.
///
/// The contract (RULES.md R-SAFE-3) is this. `serve` runs a connection to
/// its end. It authenticates it through the services' authenticators, each
/// check on a login's thread (`Services::logins`), within
/// SERVER.LOGIN_TIMEOUT_MS of `Connection::arrived` (`Services::login`). It
/// runs each statement on a worker (`Services::run`, `Services::spawn`,
/// `Services::spawn_with`). It ends when the client goes, the server stops
/// (`Services::stopping`) or its operator ends it (`Present::ended`), and
/// ends its session on a worker. `refuse` tells the client why it is
/// refused, and closes.
pub trait Protocol: Send + Sync {
    /// The protocol's name.
    fn name(&self) -> &'static str;
    /// Serves `connection` to its end.
    fn serve(&self, connection: Connection) -> Serving;
    /// Refuses `transport`'s client for `why`.
    fn refuse(&self, transport: Box<dyn Transport>, why: SqlError) -> Serving;
}

/// A connection taken, for a `Protocol` to serve.
pub struct Connection {
    /// Its stream.
    pub transport: Box<dyn Transport>,
    /// Who it came from.
    pub peer: Peer,
    /// What the server shares.
    pub services: Services,
    /// Its row of INFORMATION_SCHEMA.CONNECTIONS, for what serves it to
    /// say who logged in and whether a statement runs (`shown.rs`).
    pub present: Present,
    /// When it was taken. Its SERVER.LOGIN_TIMEOUT_MS runs from then, with
    /// TLS's handshake and authentication within the one limit
    /// (`Services::login`).
    pub arrived: Instant,
}

/// A listener, and the protocol it serves.
pub struct Endpoint {
    /// Where connections come from.
    pub listener: Box<dyn Listener>,
    /// What serves them.
    pub protocol: Arc<dyn Protocol>,
    /// The TLS that secures them, if any.
    pub tls: Option<Arc<Tls>>,
}

/// \[DESIGN\] A server of `Database`. The database stays the caller's,
/// who may run sessions of its own beside the server's.
pub struct Server {
    db: Database,
    authenticators: Vec<Arc<dyn Authenticator>>,
    shown: Arc<Shown>,
    /// What checks logins once it serves, made with it, so a test may read it.
    pub(crate) logins: Arc<Logins>,
    /// The databases it serves beside `db`, its default (RULES.md D1551).
    databases: Databases,
}

impl Server {
    /// A server of `db`, with no authenticator yet. The server's settings
    /// are declared on `db`, unless they are already. Its passwords'
    /// verifiers for the users SQL creates are made as they say
    /// (`password::Pbkdf2`, told SERVER.PASSWORD_ITERATIONS as it changes).
    /// Its tables, CONNECTIONS, SERVER, CONNECTION_ATTRIBUTES and
    /// STATEMENT_PROGRESS, and what END and CANCEL CONNECTION reach its
    /// connections by (`Operator`), are registered with `db` (`shown.rs`),
    /// in place of any of a server before.
    /// So are SERVER.DATABASES, the databases it serves beside `db`, and
    /// what OPEN and CLOSE DATABASE reach them by (`databases.rs`).
    ///
    /// # Errors
    ///
    /// As `settings::declare`, registering a system table or setting a
    /// plug-in fails.
    pub fn new(db: Database) -> Result<Server> {
        let shown = crate::databases::serving(&db)?;
        let databases = Databases::of(&db)?;
        Ok(Server { db, authenticators: Vec::new(), shown, logins: Arc::default(), databases })
    }

    /// The database served.
    pub fn database(&self) -> &Database {
        &self.db
    }

    /// What ends its connections at an operator's word, kept apart from
    /// the server, so it is used while the server serves.
    pub fn operator(&self) -> Operator {
        Operator::of(&self.shown)
    }

    /// \[EXTENSION\] The databases it serves beside its default, kept apart
    /// from the server, so they are opened and closed while it serves
    /// (RULES.md D1551).
    pub fn databases(&self) -> Databases {
        self.databases.clone()
    }

    /// \[EXTENSION\] Sets what opens the databases SERVER.DATABASES lists,
    /// each by its directory, and closes them (RULES.md D1551).
    pub fn set_opener(&mut self, opener: Arc<dyn Opener>) {
        self.databases.set_opener(opener);
    }

    /// Adds `authenticator`, for clients that ask for its mechanism.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if one of its mechanism is added already.
    pub fn add_authenticator(&mut self, authenticator: Arc<dyn Authenticator>) -> Result<()> {
        if self.authenticators.iter().any(|a| a.mechanism() == authenticator.mechanism()) {
            return Err(SqlError::new(Code::Api, format!("[DESIGN] mechanism {} has an authenticator", authenticator.mechanism())));
        }
        self.authenticators.push(authenticator);
        Ok(())
    }

    /// Serves `endpoints` until `stop` is done, as `serve_until` does, with
    /// no second telling to hurry it.
    pub async fn serve(self, endpoints: Vec<Endpoint>, stop: impl Future<Output = ()>) {
        self.serve_until(endpoints, stop, std::future::pending()).await;
    }

    /// Serves `endpoints` until `stop` is done, first polled once it takes
    /// connections and has told `Event::Listening`. It then takes no
    /// connection, lets each finish its statement and closes it, and returns
    /// once all are. Past SERVER.SHUTDOWN_TIMEOUT_MS, or once `hurry` is
    /// done, it hurries. It cancels every session's statement and ends every
    /// wait on a client. `hurry` is first polled once `stop` is, so a signal
    /// it waits for is the next one. It runs on the caller's runtime, whose
    /// blocking threads should be as many as SERVER.WORKERS may say
    /// (`settings::MAX_WORKERS`).
    ///
    /// Before it takes connections, it opens the databases SERVER.DATABASES
    /// lists, each that fails told and left closed, and it opens and closes
    /// them as the setting changes. Once every connection is closed, it
    /// closes them (`databases.rs`).
    pub async fn serve_until(self, endpoints: Vec<Endpoint>, stop: impl Future<Output = ()>, hurry: impl Future<Output = ()>) {
        let (announce, heard) = stage::channel();
        let limits = (Arc::new(Limit::default()), Arc::new(Limit::default()));
        let throttles = (Throttle::default(), Throttle::default(), Throttle::default());
        let databases = self.databases.clone();
        let shared = Arc::new(Shared { hot: Arc::default(), stop: heard, cancels: Arc::default(), throttles, databases });
        let home = Served::default_of(self.db, self.authenticators, (self.shown, self.logins));
        // [EXTENSION] SERVER shows the client authorities of its listeners'
        // TLS, each endpoint's the same (RULES.md D3525). A server serves
        // once, so it is set once.
        if let Some(tls) = endpoints.iter().find_map(|e| e.tls.as_ref()) {
            drop(home.shown.tls.set(Arc::downgrade(tls)));
        }
        let services = Services::of(shared, home);
        let followed = services.databases().follow().await;
        let addresses = endpoints.iter().map(|e| e.listener.address()).collect();
        let mut listening = JoinSet::new();
        for endpoint in endpoints {
            listening.spawn(listen(endpoint, services.clone(), (Arc::clone(&limits.0), Arc::clone(&limits.1))));
        }
        services.database().tell(&Event::Listening { addresses });
        stop.await;
        announce.send(Stage::Stopping);
        followed.abort();
        services.database().tell(&Event::Stopping { connections: u64::try_from(limits.0.held()).unwrap_or(u64::MAX) });
        stopped(&services, &mut listening, hurry, &announce).await;
        services.databases().close_all().await;
    }
}

/// Done once every connection of `listening` has ended, after the server
/// was told to stop. Past SERVER.SHUTDOWN_TIMEOUT_MS, or once `hurry` is
/// done, it hurries, `announce` telling the connections so.
async fn stopped(services: &Services, listening: &mut JoinSet<()>, hurry: impl Future<Output = ()>, announce: &stage::Announce) {
    let deadline = async {
        match millis(services.database(), SHUTDOWN_TIMEOUT_MS) {
            Some(limit) => tokio::time::sleep(limit).await,
            None => std::future::pending().await,
        }
    };
    tokio::select! {
        () = drained(listening) => return,
        () = deadline => {}
        () = hurry => {}
    }
    announce.send(Stage::Hurried);
    services.database().tell(&Event::StopHurried { sessions: services.cancel_all() });
    loop {
        tokio::select! {
            () = drained(listening) => return,
            () = tokio::time::sleep(RECANCEL) => { services.cancel_all(); }
        }
    }
}

/// Done once every task of `tasks` is.
async fn drained(tasks: &mut JoinSet<()>) {
    while tasks.join_next().await.is_some() {}
}

/// Takes `endpoint`'s connections until the server stops, and then waits
/// for every one to end. Each is served or refused on a task of its own
/// while it has a place among the connections and the refusals in flight,
/// and otherwise closed at once.
async fn listen(endpoint: Endpoint, services: Services, (connections, refusals): (Arc<Limit>, Arc<Limit>)) {
    let mut open = JoinSet::new();
    loop {
        tokio::select! {
            () = services.stopping() => break,
            Some(_) = open.join_next(), if !open.is_empty() => {}
            accepted = endpoint.listener.accept() => match accepted {
                Ok((transport, peer)) => {
                    let (most, by_descriptors) = most_connections(&services);
                    let limits = (most, count(services.database(), MAX_REFUSALS));
                    if let Some(place) = place(&connections, &refusals, limits) {
                        let protocol = Arc::clone(&endpoint.protocol);
                        let arrival = Arrival { protocol, tls: endpoint.tls.clone(), services: services.clone(), by_descriptors };
                        open.spawn(arrival.welcome(transport, peer, place));
                    } else {
                        services.served().shown.closed.fetch_add(1, Ordering::Relaxed);
                        services.refused();
                        drop(transport);
                    }
                }
                Err(e) => {
                    // An accept a signal interrupts is no failure, and is asked again at once (RULES.md D1047).
                    if e.kind() != std::io::ErrorKind::Interrupted {
                        services.accept_failed(&e);
                        tokio::time::sleep(ACCEPT_BACKOFF).await;
                    }
                }
            },
        }
    }
    drop(endpoint.listener);
    while open.join_next().await.is_some() {}
}

/// \[DESIGN\] The most connections taken now, SERVER.MAX_CONNECTIONS or
/// fewer if the descriptors have room for fewer (RULES.md D3703), and
/// whether the descriptors bound it.
fn most_connections(services: &Services) -> (usize, bool) {
    let set = count(services.database(), MAX_CONNECTIONS);
    let room = services.databases().connections_room().unwrap_or(usize::MAX);
    (set.min(room), room < set)
}

/// What a connection taken is served with.
struct Arrival {
    protocol: Arc<dyn Protocol>,
    tls: Option<Arc<Tls>>,
    services: Services,
    /// Whether the descriptors bound the connections as it came, so a
    /// refusal says so.
    by_descriptors: bool,
}

impl Arrival {
    /// Secures `transport` as the endpoint says, then serves it if its
    /// `place` is under the limit of connections, and otherwise refuses it.
    /// It runs in its own task, so neither TLS nor a refusal holds up the
    /// connections after it. Its place and its row of CONNECTIONS are given
    /// back as its stream shuts down or is dropped, before its client can
    /// see it closed (`holding.rs`). The stream is held so below TLS, for a
    /// handshake that fails, and above, before TLS's close_notify.
    async fn welcome(self, transport: Box<dyn Transport>, peer: Peer, place: Place) {
        let arrived = Instant::now();
        let (served, taken) = match place {
            Place::Served(taken) => (true, taken),
            Place::Refused(taken) => (false, taken),
        };
        let kept = Hold::new();
        kept.keep(taken);
        let transport: Box<dyn Transport> = Box::new(Holding::new(transport, kept.clone()));
        let Some((secured, peer)) = self.secured(transport, peer, arrived).await else { return };
        let above: Box<dyn Transport> = Box::new(Holding::new(secured, kept.clone()));
        if served {
            let (present, listed) = self.services.served().shown.connected(&peer);
            kept.keep(listed);
            self.protocol.serve(Connection { transport: above, peer, services: self.services, present, arrived }).await;
        } else {
            self.services.served().shown.refused.fetch_add(1, Ordering::Relaxed);
            self.services.refused();
            let why = if self.by_descriptors { too_few_descriptors() } else { too_many() };
            self.protocol.refuse(above, why).await;
        }
    }

    /// `transport` and `peer` secured, if the endpoint has TLS and the
    /// client begins it. It is none if the handshake fails, or if the client
    /// is in the clear where TLS is required, which it is told.
    async fn secured(&self, transport: Box<dyn Transport>, peer: Peer, arrived: Instant) -> Option<(Box<dyn Transport>, Peer)> {
        let Some(tls) = &self.tls else { return Some((transport, peer)) };
        let handshake = self.services.login(arrived, async { Ok(tls.secure(transport).await) });
        let name = peer.name();
        let told = |e: &SqlError| self.services.database().tell(&Event::TlsFailed { peer: name, message: e.msg.clone() });
        match handshake.await {
            Ok(Ok(Secured::Tls(secured, Handshaken { certificate, issued, end_point, exporter }))) => {
                Some((secured, Peer { secure: true, certificate, issued, end_point, exporter, ..peer }))
            }
            Ok(Ok(Secured::Plain(plain))) => {
                if tls.required() {
                    self.protocol.refuse(plain, clear()).await;
                    return None;
                }
                Some((plain, peer))
            }
            // A client whose handshake failed cannot be told why in the
            // protocol, as TLS has told it by its alert. The operator is
            // told. The stream is closed as any is, so a client still
            // sending its handshake reads the alert before the end on every
            // platform (RULES.md D3090).
            Ok(Err(Unsecured { why, transport: mut given })) => {
                told(&broken(why.to_string()));
                crate::transport::ending::end(&mut *given).await;
                None
            }
            // The handshake ran past SERVER.LOGIN_TIMEOUT_MS, or the server
            // hurries, and its stream went with it.
            Err(e) => {
                told(&e);
                None
            }
        }
    }
}

/// The refusal of a client in the clear where TLS is required (SQLSTATE
/// 08004).
fn clear() -> SqlError {
    SqlError::new(Code::Connection, "[DESIGN] this server takes TCP connections over TLS only").with_state(SqlState::CONNECTION_REJECTED)
}

/// The refusal of a connection past the limit (SQLSTATE 08004).
fn too_many() -> SqlError {
    SqlError::new(Code::Connection, "[DESIGN] the server has as many connections as it takes").with_state(SqlState::CONNECTION_REJECTED)
}

/// The refusal of a connection past what the process's descriptors have
/// room for (SQLSTATE 08004, RULES.md D3703).
fn too_few_descriptors() -> SqlError {
    let msg = "[DESIGN] RULES.md D3703: the server has as many connections as its process's limit of open files leaves room for";
    SqlError::new(Code::Connection, msg).with_state(SqlState::CONNECTION_REJECTED)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D42. A connection taken is served while
    /// fewer than the most are. Past them, it is refused while fewer than
    /// SERVER.MAX_REFUSALS refusals are in flight. Past these, it is given no
    /// place, to be closed at once. A place given back makes room again.
    #[test]
    fn connections_past_the_limit_are_refused_then_closed() {
        let (connections, refusals) = (Arc::new(Limit::default()), Arc::new(Limit::default()));
        let limits = (1, crate::settings::DEFAULT_MAX_REFUSALS);
        let served = place(&connections, &refusals, limits);
        assert!(matches!(served, Some(Place::Served(_))));
        let refused: Vec<Option<Place>> = (0..limits.1).map(|_| place(&connections, &refusals, limits)).collect();
        assert!(refused.iter().all(|p| matches!(p, Some(Place::Refused(_)))));
        assert!(place(&connections, &refusals, limits).is_none(), "closed at once");
        assert!(place(&connections, &refusals, (1, 0)).is_none(), "none refused, told why, past 0");
        drop(refused);
        assert!(matches!(place(&connections, &refusals, limits), Some(Place::Refused(_))), "room again");
        drop(served);
        assert!(matches!(place(&connections, &refusals, limits), Some(Place::Served(_))));
    }
}
