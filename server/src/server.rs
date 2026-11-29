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
//! statements its sessions run are cancelled (RULES.md D44), and every wait
//! on a client ends, so each connection is closed, its session rolled back.
//!
//! It tells what it does (`told.rs`). It tells where it listens, that it
//! stops or hurries, accepts that failed, TLS and logins that failed, and
//! connections refused past SERVER.MAX_CONNECTIONS.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use tokio::task::JoinSet;
use turborel::db::Database;
use turborel::diagnostics::Event;
use turborel::error::{Code, Result, SqlError, SqlState};
use turborel::settings::ON;
use turborel::txn::Stop;
use turborel::value::Value;
use turborel_protocol::{CancelKey, broken};

pub use crate::cancels::Registered;
pub use crate::limit::Permit;
pub(crate) use closed::{IDLE_WAITING, hurrying, went_past};

mod closed;
mod stage;

use stage::Stage;

use crate::auth::{Authenticator, Peer};
use crate::cancels::Cancels;
use crate::holding::{Hold, Holding};
use crate::limit::{Held, Limit};
use crate::logins::Logins;
use crate::password::Pbkdf2;
use crate::settings::{
    IDLE_IN_TRANSACTION_TIMEOUT_MS, IDLE_TIMEOUT_MS, LOGIN_TIMEOUT_MS, MAX_CONNECTIONS, MAX_REFUSALS, MAX_WORKERS, SHUTDOWN_TIMEOUT_MS,
};
use crate::settings::{count, declare, millis};
use crate::shown::{self, Operator, Present, Shown};
use crate::tls::{Handshaken, Secured, Tls};
use crate::told::{Throttle, Told};
use crate::transport::{Listener, Transport};

/// \[DESIGN\] How long a listener waits after failing to accept, so a
/// failure that lasts, such as running out of file descriptors, does not
/// keep a thread busy. It is fixed, not a setting (RULES.md D36), as it
/// answers a failure of the system's, which no work of the server's tunes.
const ACCEPT_BACKOFF: Duration = Duration::from_millis(100);

/// \[DESIGN\] How often a server hurrying cancels its sessions' statements
/// again, so one begun as it hurried is cancelled too.
const RECANCEL: Duration = Duration::from_millis(100);

/// A connection's place. Under SERVER.MAX_CONNECTIONS it is served, and
/// among the refusals in flight it is refused.
enum Place {
    Served(Held),
    Refused(Held),
}

/// The place of a connection taken. It is under `most` of `connections`,
/// or else among `refusing` refusals in flight (SERVER.MAX_REFUSALS), and
/// none past these.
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

/// \[DESIGN\] What a server shares with the connections it serves.
#[derive(Clone)]
pub struct Services(Arc<Shared>);

/// What the services share.
struct Shared {
    db: Database,
    authenticators: Vec<Arc<dyn Authenticator>>,
    workers: Arc<Limit>,
    /// The connections keeping a thread waiting for their next request, as
    /// many as `MAX_WORKERS` at most. They are the blocking pool's threads
    /// beside those running statements (`native/lent.rs`, `runtime.rs`).
    hot: Arc<Limit>,
    stop: stage::Heard,
    /// What cancels each connection's statements, by its key (RULES.md D45).
    cancels: Arc<Cancels>,
    /// What it shows of itself (`shown.rs`).
    shown: Arc<Shown>,
    /// Failed accepts, and connections refused, told at most once a minute.
    throttles: (Throttle, Throttle),
    /// What checks logins, apart from the workers (`logins.rs`).
    logins: Arc<Logins>,
}

impl Services {
    /// The database served.
    pub fn database(&self) -> &Database {
        &self.0.db
    }

    /// The authenticator of `mechanism`, if the server has one, or else if
    /// an extension of the database brings one (`extensions.rs`). Its
    /// refusals are told, for an audit of who tried to connect.
    pub fn authenticator(&self, mechanism: &str) -> Option<Arc<dyn Authenticator>> {
        let own = self.0.authenticators.iter().find(|a| a.mechanism() == mechanism).cloned();
        let inner = own.or_else(|| crate::extensions::extended(&self.0.db, mechanism))?;
        Some(Arc::new(Told { inner, db: self.0.db.clone() }))
    }

    /// Runs `work` on a worker once one is free, as fewer statements run
    /// than SERVER.WORKERS says.
    ///
    /// # Errors
    ///
    /// A connection failure if the worker failed, which is a defect.
    pub async fn run<T: Send + 'static>(&self, work: impl FnOnce() -> T + Send + 'static) -> Result<T> {
        self.spawn(work).await.await.map_err(|_| broken("[DESIGN] a worker failed"))
    }

    /// `work` on a worker, once fewer statements run than SERVER.WORKERS
    /// says. It is counted waiting until then, and busy while it runs. Its
    /// handle may be dropped, as a request's is, its replies the worker's.
    pub async fn spawn<T: Send + 'static>(&self, work: impl FnOnce() -> T + Send + 'static) -> tokio::task::JoinHandle<T> {
        self.spawn_with(move |permit| {
            let done = work();
            drop(permit);
            done
        })
        .await
    }

    /// As `spawn`, with `work` given its permit, to give up while it waits
    /// on its client and take again (`Permit`).
    pub async fn spawn_with<T: Send + 'static>(&self, work: impl FnOnce(Permit) -> T + Send + 'static) -> tokio::task::JoinHandle<T> {
        let permit = self.permit().await;
        tokio::task::spawn_blocking(move || work(permit))
    }

    /// A worker's permit, for work a connection's own thread runs
    /// (`native/home.rs`), taken as `spawn` takes it.
    pub(crate) async fn permit(&self) -> Permit {
        Permit::taken(&self.0.workers, &self.0.shown, &self.0.db).await
    }

    /// A connection's place among those keeping a thread of the blocking
    /// pool, a worker waiting for their next request or a home of their
    /// own (`native/home.rs`), if fewer than `MAX_WORKERS` do. The pool so
    /// has a thread for each beside the statements running. It is held while
    /// the connection keeps one. Neither holds a permit while it waits, so a
    /// statement waiting for one is not kept waiting by it.
    pub(crate) fn hot(&self) -> Option<Held> {
        self.0.hot.try_take(MAX_WORKERS)
    }

    /// What checks logins, on threads apart from the workers, and slows
    /// clients whose logins fail (`logins.rs`).
    pub fn logins(&self) -> &Logins {
        &self.0.logins
    }

    /// `work`, if it is done within SERVER.LOGIN_TIMEOUT_MS of `arrived`,
    /// when the connection was taken. That covers it being secured and
    /// authenticated, the two within the one limit, so a client that never
    /// finishes does not hold its place.
    ///
    /// # Errors
    ///
    /// As `work` fails, or a connection failure if the time ran out.
    pub async fn login<T>(&self, arrived: Instant, work: impl Future<Output = Result<T>>) -> Result<T> {
        self.bounded(LOGIN_TIMEOUT_MS, arrived, work, "to begin TLS and authenticate").await
    }

    /// `work`, if it is done within SERVER.IDLE_TIMEOUT_MS, as the server
    /// waits on its client for a request or to take what it is sent.
    ///
    /// # Errors
    ///
    /// As `work` fails, or a connection failure if the time ran out.
    pub async fn idle<T>(&self, work: impl Future<Output = Result<T>>) -> Result<T> {
        self.bounded(IDLE_TIMEOUT_MS, Instant::now(), work, IDLE_WAITING).await
    }

    /// `work`, if it is done within the milliseconds of the setting `name`
    /// of `from`, and before the server hurries. A setting of 0 is no limit.
    /// The connection fails once the time runs out, having waited
    /// `waiting`, or once the server hurries.
    async fn bounded<T>(&self, name: &str, from: Instant, work: impl Future<Output = Result<T>>, waiting: &str) -> Result<T> {
        let timed = async {
            let Some(limit) = millis(self.database(), name) else { return work.await };
            tokio::time::timeout(limit.saturating_sub(from.elapsed()), work).await.unwrap_or_else(|_| Err(went_past(name, limit, waiting)))
        };
        tokio::select! {
            done = timed => done,
            () = self.hurried() => Err(hurrying()),
        }
    }

    /// Whether the server hurries, for a worker that waits on its client
    /// itself, as `bounded` would end its wait (`native/lent.rs`).
    pub(crate) fn is_hurried(&self) -> bool {
        self.0.stop.is(Stage::Hurried)
    }

    /// `work`, if it is done within SERVER.IDLE_TIMEOUT_MS of `from`, and
    /// within SERVER.IDLE_IN_TRANSACTION_TIMEOUT_MS of it too if
    /// `in_transaction`. It bounds the server's wait for a client's next
    /// request, the wait of its worker on the client counted from `from`
    /// (RULES.md D842), as its locks are held while its transaction is
    /// active.
    ///
    /// # Errors
    ///
    /// As `work` fails, or a connection failure if the time ran out.
    pub async fn idle_since<T>(&self, from: Instant, in_transaction: bool, work: impl Future<Output = Result<T>>) -> Result<T> {
        let waiting = "with its transaction active and nothing from the client";
        let work =
            async { if in_transaction { self.bounded(IDLE_IN_TRANSACTION_TIMEOUT_MS, from, work, waiting).await } else { work.await } };
        self.bounded(IDLE_TIMEOUT_MS, from, work, IDLE_WAITING).await
    }

    /// Whether the server still takes statements.
    pub fn is_serving(&self) -> bool {
        self.0.stop.is(Stage::Serving)
    }

    /// Done once the server stops.
    pub async fn stopping(&self) {
        let mut stop = self.0.stop.watch();
        // An error means the server is gone, so it has stopped too.
        let _ = stop.wait_for(|stage| *stage != Stage::Serving).await;
    }

    /// Done once the server hurries.
    async fn hurried(&self) {
        let mut stop = self.0.stop.watch();
        // An error means the server is gone, which ends every wait too.
        let _ = stop.wait_for(|stage| *stage == Stage::Hurried).await;
    }

    /// One more connection refused past SERVER.MAX_CONNECTIONS, told at
    /// most once a minute.
    fn refused(&self) {
        if let Some(refused) = self.0.throttles.1.one(Instant::now()) {
            let limit = u64::try_from(count(self.database(), MAX_CONNECTIONS)).unwrap_or(u64::MAX);
            self.database().tell(&Event::ConnectionsRefused { refused, limit });
        }
    }

    /// One more accept that failed, for `why`, told at most once a minute.
    fn accept_failed(&self, why: &std::io::Error) {
        if let Some(failures) = self.0.throttles.0.one(Instant::now()) {
            self.database().tell(&Event::AcceptFailed { failures, message: why.to_string() });
        }
    }

    /// \[DESIGN\] A new key that cancels `stop`'s statements from another
    /// connection (RULES.md D45). It is kept until what is returned is
    /// dropped (`Cancels::register`).
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if the system gives no randomness.
    pub fn register_cancel(&self, stop: Arc<Stop>) -> Result<Registered> {
        self.0.cancels.register(stop)
    }

    /// The attributes of the requests running, which QUERY_ATTRIBUTE reads
    /// (RULES.md D191).
    pub(crate) fn requests(&self) -> &Arc<shown::Requests> {
        &self.0.shown.requests
    }

    /// \[DESIGN\] Cancels the statement the session of `key` runs, if it
    /// is one's (RULES.md D45).
    pub fn cancel(&self, key: &CancelKey) {
        self.0.cancels.cancel(key);
    }
}

/// \[DESIGN\] A server of `Database`. The database stays the caller's,
/// who may run sessions of its own beside the server's.
pub struct Server {
    db: Database,
    authenticators: Vec<Arc<dyn Authenticator>>,
    shown: Arc<Shown>,
    /// What checks logins once it serves, made with it, so a test may read it.
    pub(crate) logins: Arc<Logins>,
}

impl Server {
    /// A server of `db`, with no authenticator yet. The server's settings
    /// are declared on `db`, unless they are already. Its passwords'
    /// verifiers for the users SQL creates are made as they say
    /// (`password::Pbkdf2`, told SERVER.PASSWORD_ITERATIONS as it changes).
    /// Its tables, CONNECTIONS, SERVER and CONNECTION_ATTRIBUTES, and what
    /// END and CANCEL CONNECTION reach its connections by (`Operator`), are
    /// registered with `db` (`shown.rs`), in place of any of a server before.
    ///
    /// # Errors
    ///
    /// As `settings::declare`, registering a system table or setting a
    /// plug-in fails.
    pub fn new(db: Database) -> Result<Server> {
        declare(&db)?;
        // A row's second writer waits for the first to end, as clients of a
        // server expect, and deadlocks are refused (RULES.md D28).
        db.set_setting_default("LOCKS.WAIT", &Value::Char(ON.into()))?;
        db.set_credentials(Box::new(Pbkdf2::of(&db)))?;
        let shown = Arc::new(Shown::default());
        db.register_system_table(Box::new(shown::Connections(Arc::clone(&shown))))?;
        db.register_system_table(Box::new(shown::Server(Arc::clone(&shown), db.ended_counts())))?;
        db.register_system_table(Box::new(shown::ConnectionAttributes(Arc::clone(&shown))))?;
        db.replace_scalar_function(Box::new(shown::QueryAttribute(Arc::clone(&shown.requests))))?;
        db.set_served_connections(Box::new(Operator::of(&shown)))?;
        Ok(Server { db, authenticators: Vec::new(), shown, logins: Arc::default() })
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
    pub async fn serve_until(self, endpoints: Vec<Endpoint>, stop: impl Future<Output = ()>, hurry: impl Future<Output = ()>) {
        let (announce, heard) = stage::channel();
        let limits = (Arc::new(Limit::default()), Arc::new(Limit::default()));
        let (cancels, throttles) = (Arc::default(), (Throttle::default(), Throttle::default()));
        let (db, authenticators, shown, logins) = (self.db, self.authenticators, self.shown, self.logins);
        let (workers, hot) = (Arc::default(), Arc::default());
        let services = Services(Arc::new(Shared { db, authenticators, workers, hot, stop: heard, cancels, shown, throttles, logins }));
        let addresses = endpoints.iter().map(|e| e.listener.address()).collect();
        let mut listening = JoinSet::new();
        for endpoint in endpoints {
            listening.spawn(listen(endpoint, services.clone(), (Arc::clone(&limits.0), Arc::clone(&limits.1))));
        }
        services.database().tell(&Event::Listening { addresses });
        stop.await;
        announce.send(Stage::Stopping);
        services.database().tell(&Event::Stopping { connections: u64::try_from(limits.0.held()).unwrap_or(u64::MAX) });
        let deadline = async {
            match millis(services.database(), SHUTDOWN_TIMEOUT_MS) {
                Some(limit) => tokio::time::sleep(limit).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            () = drained(&mut listening) => return,
            () = deadline => {}
            () = hurry => {}
        }
        announce.send(Stage::Hurried);
        services.database().tell(&Event::StopHurried { sessions: services.0.cancels.cancel_all() });
        loop {
            tokio::select! {
                () = drained(&mut listening) => return,
                () = tokio::time::sleep(RECANCEL) => { services.0.cancels.cancel_all(); }
            }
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
                    let limits = (count(services.database(), MAX_CONNECTIONS), count(services.database(), MAX_REFUSALS));
                    if let Some(place) = place(&connections, &refusals, limits) {
                        let arrival = Arrival { protocol: Arc::clone(&endpoint.protocol), tls: endpoint.tls.clone(), services: services.clone() };
                        open.spawn(arrival.welcome(transport, peer, place));
                    } else {
                        services.0.shown.closed.fetch_add(1, Ordering::Relaxed);
                        services.refused();
                        drop(transport);
                    }
                }
                Err(e) => {
                    // An accept a signal interrupts is no failure, and is asked
                    // again at once (RULES.md D1047).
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

/// What a connection taken is served with.
struct Arrival {
    protocol: Arc<dyn Protocol>,
    tls: Option<Arc<Tls>>,
    services: Services,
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
            let (present, listed) = self.services.0.shown.connected(&peer);
            kept.keep(listed);
            self.protocol.serve(Connection { transport: above, peer, services: self.services, present, arrived }).await;
        } else {
            self.services.0.shown.refused.fetch_add(1, Ordering::Relaxed);
            self.services.refused();
            self.protocol.refuse(above, too_many()).await;
        }
    }

    /// `transport` and `peer` secured, if the endpoint has TLS and the
    /// client begins it. It is none if the handshake fails, or if the client
    /// is in the clear where TLS is required, which it is told.
    async fn secured(&self, transport: Box<dyn Transport>, peer: Peer, arrived: Instant) -> Option<(Box<dyn Transport>, Peer)> {
        let Some(tls) = &self.tls else { return Some((transport, peer)) };
        let handshake = self.services.login(arrived, async { tls.secure(transport).await.map_err(|e| broken(e.to_string())) });
        let name = peer.name();
        let told = |e: &SqlError| self.services.database().tell(&Event::TlsFailed { peer: name, message: e.msg.clone() });
        match handshake.await {
            Ok(Secured::Tls(secured, Handshaken { certificate, end_point, exporter })) => {
                Some((secured, Peer { secure: true, certificate, end_point, exporter, ..peer }))
            }
            Ok(Secured::Plain(plain)) => {
                if tls.required() {
                    self.protocol.refuse(plain, clear()).await;
                    return None;
                }
                Some((plain, peer))
            }
            // A client whose handshake failed cannot be told why in the
            // protocol, as TLS has told it. The operator is told.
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
