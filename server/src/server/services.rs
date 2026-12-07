//! \[DESIGN\] What a server shares with the connections it serves (RULES.md
//! D42, D1551). Some of it is the server's, shared by every database it
//! serves. That is whether it stops, the keys that cancel statements, the
//! connections keeping a thread, its throttled diagnostics and the
//! databases it serves. The rest is one database's own (`Served`). That is
//! the database, its authenticators, its workers, what it shows and its
//! logins. A connection is served on its server's default database until
//! its Hello names another (`Services::named`), and on that one's alone
//! from then on, so nothing of one database's reaches another's sessions.

use std::future::Future;
use std::sync::Arc;
use std::time::Instant;

use turborel::db::Database;
use turborel::diagnostics::Event;
use turborel::error::Result;
use turborel::txn::Stop;
use turborel_protocol::{CancelKey, broken};

use super::stage::{self, Stage};
use super::{IDLE_WAITING, hurrying, went_past};
use crate::auth::Authenticator;
use crate::cancels::{Cancels, Registered};
use crate::databases::{Databases, Served};
use crate::limit::{Held, Limit, Permit};
use crate::logins::Logins;
use crate::settings::{IDLE_IN_TRANSACTION_TIMEOUT_MS, IDLE_TIMEOUT_MS, LOGIN_TIMEOUT_MS, MAX_CONNECTIONS, MAX_WORKERS};
use crate::settings::{count, millis};
use crate::shown;
use crate::told::{Throttle, Told};

/// \[DESIGN\] What a server shares with the connections it serves, and the
/// database a connection is served on.
#[derive(Clone)]
pub struct Services {
    server: Arc<Shared>,
    served: Arc<Served>,
}

/// What the server shares across its databases.
pub(super) struct Shared {
    /// The connections keeping a thread waiting for their next request, as
    /// many as `MAX_WORKERS` at most. They are the blocking pool's threads
    /// beside those running statements (`native/lent.rs`, `runtime.rs`).
    /// The pool is the process's, so the limit is too.
    pub(super) hot: Arc<Limit>,
    pub(super) stop: stage::Heard,
    /// What cancels each connection's statements, by its key (RULES.md
    /// D45). A Cancel names no database, and a key is a secret of its
    /// connection, so the keys of every database are kept together.
    pub(super) cancels: Arc<Cancels>,
    /// Failed accepts, and connections refused, told at most once a minute.
    pub(super) throttles: (Throttle, Throttle, Throttle),
    /// The databases served beside the default (RULES.md D1551).
    pub(super) databases: Databases,
}

impl Services {
    /// The services of `served` on `shared`, the server's.
    pub(super) fn of(shared: Arc<Shared>, served: Arc<Served>) -> Services {
        Services { server: shared, served }
    }

    /// The database served.
    pub fn database(&self) -> &Database {
        &self.served.db
    }

    /// \[EXTENSION\] The name of the database served, none for the
    /// server's default (RULES.md D1551).
    pub fn database_name(&self) -> Option<&str> {
        self.served.name.as_deref()
    }

    /// \[EXTENSION\] The services of the database `name` the server serves
    /// beside its default, if it is open (RULES.md D1551). They share this
    /// one's server, and nothing of its database.
    pub fn named(&self, name: &str) -> Option<Services> {
        self.server.databases.served(name).map(|served| Services { server: Arc::clone(&self.server), served })
    }

    /// \[EXTENSION\] The database a Hello of the server naming no range
    /// and naming `named` enters, none for the default, as the program
    /// tells it (`Databases::entering`, RULES.md D4260).
    ///
    /// # Errors
    ///
    /// As the program refuses the Hello.
    pub(crate) fn entering(&self, named: Option<&str>) -> Result<Option<String>> {
        self.server.databases.entering(named)
    }

    /// The share of the database served.
    pub(crate) fn served(&self) -> &Arc<Served> {
        &self.served
    }

    /// The authenticator of `mechanism`, if the database's server has one,
    /// or else if an extension of the database brings one
    /// (`extensions.rs`). Its refusals are told, for an audit of who tried
    /// to connect.
    pub fn authenticator(&self, mechanism: &str) -> Option<Arc<dyn Authenticator>> {
        let own = self.served.authenticators.iter().find(|a| a.mechanism() == mechanism).cloned();
        let inner = own.or_else(|| crate::extensions::extended(&self.served.db, mechanism))?;
        Some(Arc::new(Told { inner, db: self.served.db.clone() }))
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
    /// (`native/home.rs`), taken as `spawn` takes it. It is one of the
    /// database's own SERVER.WORKERS, so a database whose statements are
    /// all busy holds up none of another's.
    pub(crate) async fn permit(&self) -> Permit {
        Permit::taken(&self.served.workers, &self.served.shown, &self.served.db).await
    }

    /// A connection's place among those keeping a thread of the blocking
    /// pool, a worker waiting for their next request or a home of their
    /// own (`native/home.rs`), if fewer than `MAX_WORKERS` do. The pool so
    /// has a thread for each beside the statements running. It is held while
    /// the connection keeps one. Neither holds a permit while it waits, so a
    /// statement waiting for one is not kept waiting by it.
    pub(crate) fn hot(&self) -> Option<Held> {
        self.server.hot.try_take(MAX_WORKERS)
    }

    /// What checks logins, on threads apart from the workers, and slows
    /// clients whose logins fail (`logins.rs`). Each database has its own.
    pub fn logins(&self) -> &Logins {
        &self.served.logins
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
        self.server.stop.is(Stage::Hurried)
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
        self.server.stop.is(Stage::Serving)
    }

    /// Done once the server stops.
    pub async fn stopping(&self) {
        let mut stop = self.server.stop.watch();
        // An error means the server is gone, so it has stopped too.
        let _ = stop.wait_for(|stage| *stage != Stage::Serving).await;
    }

    /// Done once the server hurries.
    async fn hurried(&self) {
        let mut stop = self.server.stop.watch();
        // An error means the server is gone, which ends every wait too.
        let _ = stop.wait_for(|stage| *stage == Stage::Hurried).await;
    }

    /// One more connection refused past SERVER.MAX_CONNECTIONS, told at
    /// most once a minute.
    pub(super) fn refused(&self) {
        if let Some(refused) = self.server.throttles.1.one(Instant::now()) {
            let limit = u64::try_from(count(self.database(), MAX_CONNECTIONS)).unwrap_or(u64::MAX);
            self.database().tell(&Event::ConnectionsRefused { refused, limit });
        }
    }

    /// \[DESIGN\] One more login refused as the budget of `db`, the
    /// database it logs in to, cannot hold its connection's floor once the
    /// copies and the pool gave way, counted
    /// and told at most once a minute (RULES.md D3910).
    pub fn over_memory(&self, db: &Database) {
        self.served().shown.refused.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.served().shown.over_memory.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if let Some(refused) = self.server.throttles.2.one(Instant::now()) {
            let shown = db.memory_followed().ok();
            let bytes = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);
            let (charged, budget) = shown.map_or((0, 0), |m| (bytes(m.connections), bytes(m.budget)));
            db.tell(&Event::ConnectionsOverMemory { refused, charged, budget });
        }
    }

    /// One more accept that failed, for `why`, told at most once a minute.
    pub(super) fn accept_failed(&self, why: &std::io::Error) {
        if let Some(failures) = self.server.throttles.0.one(Instant::now()) {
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
        self.server.cancels.register(stop)
    }

    /// The attributes of the requests running, which QUERY_ATTRIBUTE reads
    /// (RULES.md D191).
    pub(crate) fn requests(&self) -> &Arc<shown::Requests> {
        &self.served.shown.requests
    }

    /// \[DESIGN\] Cancels the statement the session of `key` runs, if it
    /// is one's (RULES.md D45).
    pub fn cancel(&self, key: &CancelKey) {
        self.server.cancels.cancel(key);
    }

    /// Cancels every session's statement, of every database, as the server
    /// hurries: how many.
    pub(super) fn cancel_all(&self) -> u64 {
        self.server.cancels.cancel_all()
    }

    /// The databases the server serves beside its default.
    pub(super) fn databases(&self) -> &Databases {
        &self.server.databases
    }
}
