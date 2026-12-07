//! \[DESIGN\] The native protocol's server side (RULES.md D42, D45). Its
//! messages are in `turborel_protocol`. A connection authenticates and then
//! runs its requests in its session, one at a time and in order. A
//! connection whose first and only message is a Cancel cancels the
//! statement another connection runs.
//!
//! A request runs on a worker, the connection's home while it has one
//! (`native/home.rs`, `native/served.rs`, RULES.md D767). The home is one
//! thread that runs each of the connection's requests while they keep
//! coming, so a session's memory is freed on the thread that took it. While a request runs, the worker is
//! lent the session, its prepared statements, their open cursors and the
//! connection's wire (`native/requests.rs`, `native/lent.rs`). It writes
//! the replies itself, a batch at a time, each within
//! SERVER.IDLE_TIMEOUT_MS. A client that reads slowly so holds the worker
//! but never more than a batch of memory. A client gone fails a write, and
//! the worker stops fetching.
//!
//! The worker reads a fast client's next request itself and runs it. It
//! waits `lent::WAITED` for one, apart from the runtime, and gives up its
//! permit to run statements meanwhile. The connection's task reads a later
//! request through the runtime and lends the session and wire again.
//!
//! The session ends on a worker too. Once the client terminates it, it ends
//! as SESSION.COMMIT_AT_END says, and a commit that fails is sent as the
//! client's error before the connection closes. A transaction that a
//! conflict or a rollback failed a statement of is rolled back whatever the
//! setting says (RULES.md D1415). A connection that ends any other way has
//! its session rolled back, as a direct invocation of SQL that terminated
//! unexpectedly [ISO/IEC 9075:1992 §20.1 GR2a]. It may be lost or failed,
//! cut by the server stopping, or ended by its operator. A watch on the
//! socket finds a client gone while its request runs (`transport/watch.rs`,
//! RULES.md D335). What runs is then canceled as an operator's ending
//! cancels it, so its locks go.
//!
//! A connection has SERVER.LOGIN_TIMEOUT_MS to authenticate, in messages of
//! at most `LOGIN_MESSAGE_BYTES`. Its checks run apart from the workers and
//! are slowed after failures from its address (`logins.rs`). The connection
//! is closed and its session rolled back once it has kept the server
//! waiting SERVER.IDLE_TIMEOUT_MS for a request or to take what it is sent.
//! While its transaction is active, the wait for a request is
//! SERVER.IDLE_IN_TRANSACTION_TIMEOUT_MS. A user's session ends at its next
//! request once the user is dropped (RULES.md D43), and any session but a
//! BACKUP holder's once its node's operator holds the database REFUSED,
//! told SQLSTATE 08T01 (D2486).
//!
//! A Hello may name the database the session is of, among those the server
//! serves (RULES.md D1550). The connection is then served on that
//! database's services alone, its users, its workers and its limits, and
//! shown by it (`databases/entered.rs`). One that names none is of the
//! server's default. A Hello of a node of a cluster may name a range, and
//! one naming a range another node writes is sent there
//! (`native/routed.rs`, RULES.md D3610).

mod copy;
mod debugging;
mod home;
mod lent;
mod lobs;
mod next;
mod notices;
mod position;
mod renew;
mod requests;
mod routed;
mod seen;
mod served;
mod status;
mod waiting;
mod wire;

use std::future::Future;
use std::sync::Arc;

use lent::{Lent, Loan, Running, Slot};
use next::{Next, next_work};
use requests::{Held, Serves};
use served::Served;
use turborel::db::{ConnectionCharge, Database, Session};
use turborel::error::{Code, Result, SqlError, SqlState};
use turborel::value::types::TypeRegistry;
use turborel_protocol::capability::{COMPRESSION, DIAGNOSTICS, STATUS};
use turborel_protocol::{Attributes, Capabilities, Reply, Request, VERSION, broken};
use wire::Wire;

use crate::auth::{Authenticator, Exchange, Peer, Step};
use crate::databases::{Entered, entered};
use crate::server::{Connection, Protocol, Registered, Services, Serving};
use crate::settings;
use crate::shown::Present;
use crate::told;
use crate::transport::{Transport, Watch};

/// \[DESIGN\] How often a statement of a connection its operator ended is
/// canceled again until it stops. A cancel made before the statement
/// began does nothing (RULES.md D44). The period is that of a wait for a
/// lock.
const CANCEL_AGAIN: std::time::Duration = std::time::Duration::from_millis(20);
/// \[DESIGN\] How often a connection whose request runs is looked at for
/// its client gone (RULES.md D335). A request answered sooner is never
/// looked at.
const LOOK_AGAIN: std::time::Duration = std::time::Duration::from_millis(100);

/// \[DESIGN\] The longest message taken from a client before it is
/// authenticated, or SERVER.MAX_MESSAGE_BYTES if that is less. It is room
/// for a Hello, an Answer or a Cancel, with a user's name, a mechanism's
/// name and a proof. A connection not yet authenticated so holds little
/// memory.
pub const LOGIN_MESSAGE_BYTES: u32 = 16 * 1024;

/// \[DESIGN\] The native protocol.
#[derive(Debug, Clone, Copy, Default)]
pub struct Native;

impl Protocol for Native {
    fn name(&self) -> &'static str {
        "native"
    }

    fn serve(&self, connection: Connection) -> Serving {
        Box::pin(serve(connection))
    }

    fn refuse(&self, transport: Box<dyn Transport>, why: SqlError) -> Serving {
        Box::pin(async move {
            // Refused before its Hello is read, which may be in flight, so
            // the close reads it first (`Wire::close`, RULES.md D3090).
            let mut wire = Wire::new(transport, LOGIN_MESSAGE_BYTES, TypeRegistry::default());
            wire.close_with(&why).await;
        })
    }
}

/// The ending of a connection by the server's operator (SQLSTATE 08006).
fn ended() -> SqlError {
    broken("[DESIGN] the server's operator ended the connection")
}

/// The client's next request, unless the server stops, or its operator
/// ends the connection, first (`next::received`).
async fn next(wire: &mut Wire, services: &Services, present: &Present) -> Result<Request> {
    next::received(wire, present, services.stopping()).await
}

/// What `worked` gives back once it is done. If the operator ends the
/// connection first, or `watch` finds its client gone (RULES.md D335), what
/// its session runs is canceled, again every `CANCEL_AGAIN` until it
/// stops.
async fn stopped<T>(worked: impl Future<Output = T>, present: &Present, watch: Option<Watch>) -> T {
    tokio::pin!(worked);
    let gone = async {
        match watch {
            Some(watch) => watch.gone_within(LOOK_AGAIN).await,
            None => std::future::pending().await,
        }
    };
    tokio::select! {
        back = &mut worked => return back,
        () = present.ended() => {}
        () = gone => {}
    }
    loop {
        present.cancel();
        if let Ok(back) = tokio::time::timeout(CANCEL_AGAIN, &mut worked).await {
            return back;
        }
    }
}

/// Who a connection's session is of. It holds the cancel key, registered
/// while this lives, the user it logged in as if that was a user, its
/// authorization identifier, and the role its Hello named, which a Reset
/// sets again (RULES.md D2605).
struct Login {
    key: Registered,
    user: Option<String>,
    authorization: String,
    role: Option<String>,
}

/// A client authenticated, with its session, its login and what it was
/// granted (RULES.md D185).
struct Admitted {
    session: Session,
    login: Login,
    granted: Capabilities,
    /// What the login told of the session's settings, held so a statement
    /// sends only what it changes.
    told: status::Status,
    /// Its connection's floor of memory, charged against the budget while
    /// it lasts (RULES.md D3910).
    charged: ConnectionCharge,
}

/// What a Hello offers beside its credentials, the capabilities it asks
/// for, the connection's attributes (RULES.md D185, D191), and the role its
/// session sets as it signs in (RULES.md D2605).
struct Offer {
    capabilities: Vec<String>,
    attributes: Attributes,
    role: Option<String>,
}

/// SERVER.MAX_MESSAGE_BYTES of the database `services` serves.
fn most(services: &Services) -> u32 {
    u32::try_from(settings::count(services.database(), settings::MAX_MESSAGE_BYTES)).unwrap_or(u32::MAX)
}

/// Serves `connection` to its end, on the database its Hello names.
async fn serve(connection: Connection) {
    let Connection { transport, peer, services: home, present: arrived_as, arrived } = connection;
    let mut wire = Wire::new(transport, most(&home).min(LOGIN_MESSAGE_BYTES), TypeRegistry::default());
    wire.counted(arrived_as.traffic());
    let (entered, ended) = match home.login(arrived, welcome(&mut wire, (&peer, &arrived_as), &home)).await {
        Ok(Some((entered, admitted))) => {
            let services = &entered.services;
            // A client's values of types beyond the standard read as the
            // database's (RULES.md D53).
            wire.admit(most(services), services.database().types().unwrap_or_default());
            let (returned, ended) = Box::pin(run(wire, (services, &entered.present, &peer), admitted)).await;
            wire = returned;
            (Some(entered), ended)
        }
        Ok(None) => (None, Ok(())),
        Err(e) => (None, Err(e)),
    };
    let (services, present) = entered.as_ref().map_or((&home, &arrived_as), |e| (&e.services, &e.present));
    // Its row goes before the client can read why it closes, since the
    // client takes that reply for the close itself. The shutdown would take
    // the row out only after the reply.
    present.unlisted();
    // Told within SERVER.IDLE_TIMEOUT_MS, as any reply is, because a client
    // that takes nothing would hold the connection open. A close that times
    // out leaves nothing more to tell the client, so its error is dropped.
    let closing = async {
        match ended {
            Ok(()) => wire.close().await,
            Err(e) => wire.close_with(&e).await,
        }
        Ok(())
    };
    // Boxed, as the close's drain makes the future large.
    let _ = services.idle(Box::pin(closing)).await;
}

/// A refusal of the connection's establishment (SQLSTATE 08004).
fn rejected(msg: String) -> SqlError {
    SqlError::new(Code::Connection, msg).with_state(SqlState::CONNECTION_REJECTED)
}

/// A refusal of credentials (SQLSTATE 28000).
fn refused(msg: String) -> SqlError {
    SqlError::new(Code::Connection, msg).with_state(SqlState::INVALID_AUTHORIZATION)
}

/// The client's first request. A Hello gives the database it names,
/// entered, and its session once authenticated, with its cancel key
/// registered. A Cancel is done here, and nothing more follows.
async fn welcome(wire: &mut Wire, (peer, present): (&Peer, &Present), services: &Services) -> Result<Option<(Entered, Admitted)>> {
    match next(wire, services, present).await? {
        Request::Cancel(key) => {
            services.cancel(&key);
            Ok(None)
        }
        Request::Hello { version, user, mechanism, initial, capabilities, attributes, database, role } => {
            // [EXTENSION] A session of a range another node writes is sent
            // there (RULES.md D3610).
            let database = routed::routed(wire, services, (&capabilities, &attributes, database.as_deref())).await?;
            let offer = Offer { capabilities, attributes, role };
            let entered = entered(services, present, database.as_deref()).inspect_err(|e| {
                told::hello_refused(services.database(), (&user, peer, &mechanism), e);
            })?;
            let hello = (version, user, mechanism, initial);
            let admitted = authenticate(wire, (peer, &entered.present), &entered.services, (hello, offer)).await?;
            Ok(Some((entered, admitted)))
        }
        Request::Answer(_)
        | Request::Query { .. }
        | Request::Prepare { .. }
        | Request::Execute { .. }
        | Request::Fetch { .. }
        | Request::Close { .. }
        | Request::Deallocate { .. }
        | Request::Lob(_)
        | Request::Describe(_)
        | Request::Ping
        | Request::Reset
        | Request::ChangeUser { .. }
        | Request::CopyIn { .. }
        | Request::CopyData(_)
        | Request::CopyColumns(_)
        | Request::CopyEnd { .. }
        | Request::Debug(_)
        | Request::Terminate => Err(broken("[DESIGN] a connection begins with Hello, or Cancel")),
    }
}

/// Authenticates the client of `hello`, its version, user, mechanism and
/// first bytes. The session is given once Ready is sent with its cancel
/// key and its user is shown (`Present`), its statements canceled as an
/// operator ends it. The address first waits its turn after failed logins
/// (`logins.rs`). A Hello refused before any authenticator runs is so
/// slowed, counted and told as a proof refused is.
async fn authenticate(
    wire: &mut Wire,
    (peer, present): (&Peer, &Present),
    services: &Services,
    (hello, offer): ((u32, String, String, Vec<u8>), Offer),
) -> Result<Admitted> {
    let (version, given, mechanism, initial) = hello;
    let (logins, db) = (services.logins(), services.database());
    // Refused while the database is opened again in place, as its users are
    // not yet those it holds (RULES.md D1413). No failed login is counted.
    let opened = db.login_service()?;
    logins.wait_turn(db, peer).await;
    let (user, authenticator) = match admitted(services, version, &given, &mechanism) {
        Ok(admitted) => admitted,
        Err(e) => {
            logins.failed(db, peer);
            told::hello_refused(db, (&given, peer, &mechanism), &e);
            return Err(e);
        }
    };
    let exchange = authenticator.begin(&user, peer);
    let authorization = exchanged(wire, (peer, present), services, (exchange, initial, opened)).await?;
    not_a_role(services, &authorization)?;
    let session = db.session(&authorization);
    // A database being opened again does not hold its users yet, so the
    // session is refused before its user is looked up (RULES.md D1413).
    service_of_login(db, &session, opened)?;
    // [EXTENSION] Turned away, once it proved who it is, while the database
    // is held REFUSED, told why as the operator wrote it (RULES.md D2486).
    session.held_out().map_or(Ok(()), Err)?;
    // [EXTENSION] The role the Hello names is set as SET ROLE sets it, and
    // one not granted to the user refuses the login before Ready
    // (RULES.md D2605).
    named_role(&session, offer.role.as_deref())?;
    // A user's session lasts while the user does (RULES.md D43).
    let member = db.is_user(&authorization)?.then(|| authorization.clone());
    let key = services.register_cancel(session.canceller())?;
    present.stoppable(session.canceller());
    // [EXTENSION] Refused past its user's CONNECTION LIMIT (RULES.md D1486).
    present.authenticated(&authorization, db.user_limits(&authorization)?.connections)?;
    // [DESIGN] Its floor of memory charged, refused only past what the
    // budget holds once the copies and the pool gave way (RULES.md D3910).
    let charged = charge(services, db)?;
    present.attributed(offer.attributes);
    let threshold = settings::count(db, settings::COMPRESSION_MIN_BYTES);
    let offered = if threshold == 0 { Capabilities::all().without(COMPRESSION) } else { Capabilities::all() };
    let granted = Capabilities::of(&offer.capabilities).and(offered);
    let mut told = status::Status::default();
    let mut replies = if granted.has(STATUS) { told.begun(&session) } else { Vec::new() };
    replies.extend(notices::passed_over(db, &authorization, granted)?);
    let ready =
        Reply::Ready { authorization: authorization.clone(), key: key.key, capabilities: granted.names(), server: turborel::product() };
    replies.push(ready);
    // The Notices before Ready carry their diagnostics as every later one
    // does where `diagnostics` was granted (RULES.md D186, D2604), and
    // compression begins only after Ready.
    wire.grant(None, granted.has(DIAGNOSTICS));
    wire.send_all(&replies).await?;
    wire.grant(granted.has(COMPRESSION).then_some(threshold), granted.has(DIAGNOSTICS));
    Ok(Admitted { session, login: Login { key, user: member, authorization, role: offer.role }, granted, told, charged })
}

/// \[DESIGN\] A connection admitted to `db`, its floor of memory charged
/// against the budget as it logs in and held while it lasts. A budget
/// that cannot hold the floor once the copies of the connections' threads
/// and the pool have given way refuses the login (SQLSTATE 08004), as one
/// past SERVER.MAX_CONNECTIONS is, counted and told (RULES.md D3910).
fn charge(services: &Services, db: &Database) -> Result<ConnectionCharge> {
    db.admit_connection().map_err(|e| {
        services.over_memory(db);
        rejected(format!(
            "[DESIGN] RULES.md D3910: the server has as many connections as its memory holds; {}",
            e.msg.trim_start_matches("[DESIGN] ")
        ))
    })
}

/// Refuses `session` of `db`, made for a login begun in service
/// `opened`, as `Session::check_service` does, but as a login to make
/// again (SQLSTATE 08T02) where the database was opened again since the
/// login began (RULES.md D1427). The reopen may fall after the session was
/// made, its service then an earlier one, which alone would read as a
/// connection lost (08006).
///
/// # Errors
///
/// SQLCODE -919, SQLSTATE 08T02, if the database was or is being opened
/// again since the login began; as `Database::refuse_while_reopening`.
fn service_of_login(db: &Database, session: &Session, opened: u64) -> Result<()> {
    if session.check_service().is_ok() {
        return Ok(());
    }
    db.refuse_reopened_since(opened)?;
    session.check_service()
}

/// \[EXTENSION\] Sets `role`, a role a Hello named, as `session`'s current
/// role, as SET ROLE of it would (RULES.md D2605).
///
/// # Errors
///
/// SQLSTATE 0P000 if no role of the name is granted to the session's user
/// or to PUBLIC, as SET ROLE refuses it.
fn named_role(session: &Session, role: Option<&str>) -> Result<()> {
    role.map_or(Ok(()), |role| session.set_role_named(role))
}

/// Refuses `authorization` as a session's user (SQLSTATE 28000) if it is
/// a role's name.
fn not_a_role(services: &Services, authorization: &str) -> Result<()> {
    if services.database().is_role(authorization)? {
        let msg = format!("[ISO/IEC 9075-2:2023 §19.2 GR5] {authorization} is a role's name, and a session's user is a user's");
        return Err(refused(msg));
    }
    Ok(())
}

/// The user a Hello of `version`, naming `user` and `mechanism`, logs in
/// as, and the authenticator of its mechanism. It is refused before any
/// authenticator runs if the version is not served (SQLSTATE 08004), or if
/// the user is no identifier or the mechanism is not served (28000).
fn admitted(services: &Services, version: u32, user: &str, mechanism: &str) -> Result<(String, Arc<dyn Authenticator>)> {
    if version != VERSION {
        return Err(rejected(format!("[DESIGN] protocol version {version} is not served; this server speaks {VERSION}")));
    }
    // [ISO/IEC 9075:1992 §5.4] The user is an <authorization identifier>,
    // which is an <identifier>. A regular one is folded to upper case.
    let user = turborel::lexer::authorization_identifier(user).map_err(|e| refused(format!("[DESIGN] {}", e.msg)))?;
    let authenticator =
        services.authenticator(mechanism).ok_or_else(|| refused(format!("[DESIGN] mechanism {mechanism} is not served")))?;
    Ok((user, authenticator))
}

/// The authorization identifier `exchange` accepts, given the client's
/// `initial` bytes and its answers to the challenges sent it. Each step is
/// checked apart from the workers, after the client's address waited its
/// turn (`authenticate`). A refusal is counted as a failed login
/// (`logins.rs`), unless the database was opened again since service
/// `opened`, in which the login began (RULES.md D1427).
async fn exchanged(
    wire: &mut Wire,
    (peer, present): (&Peer, &Present),
    services: &Services,
    (begun, initial, opened): (Box<dyn Exchange>, Vec<u8>, u64),
) -> Result<String> {
    let (logins, db) = (services.logins(), services.database());
    let (mut exchange, mut input) = (begun, initial);
    loop {
        let (taken, step) = logins
            .check(db, move || {
                let step = exchange.step(&input);
                (exchange, step)
            })
            .await?;
        exchange = taken;
        let refusal = match step {
            Step::Challenge(challenge) => {
                wire.send_now(&Reply::Challenge(challenge)).await?;
                None
            }
            Step::Accept(authorization) => {
                logins.accepted(peer);
                return Ok(authorization);
            }
            Step::Refuse(why) => Some(refused(why)),
            // [EXTENSION] A certificate issued before its user's cutoff
            // (RULES.md D3023).
            Step::Superseded(why) => Some(refused(why).with_state(SqlState::CERTIFICATE_BEFORE_CUTOFF)),
        };
        if let Some(refusal) = refusal {
            // A refusal checked against the users of a database opened
            // again meanwhile says nothing of the password (RULES.md D1427).
            db.refuse_reopened_since(opened)?;
            logins.failed(db, peer);
            return Err(refusal);
        }
        let Request::Answer(answer) = next(wire, services, present).await? else {
            return Err(broken("[DESIGN] a challenge is answered with Answer"));
        };
        input = answer;
    }
}

/// SERVER.BATCH_BYTES, SERVER.MAX_STATEMENTS and SERVER.LOB_INLINE_BYTES
/// as they are now.
fn limits(services: &Services) -> (usize, usize, usize) {
    let db = services.database();
    (
        settings::count(db, settings::BATCH_BYTES),
        settings::count(db, settings::MAX_STATEMENTS),
        settings::count(db, settings::LOB_INLINE_BYTES),
    )
}

/// Runs the client's requests in `admitted`'s session until it terminates,
/// the connection fails or the server stops. It then ends the session on a
/// worker. A session the client terminated ends as SESSION.COMMIT_AT_END
/// says, and its failure is returned to be sent before the connection
/// closes. Any other is rolled back [ISO/IEC 9075:1992 §20.1 GR2a].
///
/// Each request read here runs on a worker lent the session and `wire`
/// (`native/lent.rs`). The worker answers a fast client's next requests
/// too, shown running meanwhile. The wire comes back with the outcome, for
/// the connection to close with. A Reset or a ChangeUser renews the
/// session here (`native/renew.rs`).
async fn run(wire: Wire, (services, present, peer): (&Services, &Present, &Peer), admitted: Admitted) -> (Wire, Result<()>) {
    let Admitted { session, mut login, granted, told, charged: _charged } = admitted;
    let slot = Slot::new();
    let mut running = Running::new(services, present, login.user.as_deref());
    let serves = Serves { db: services.database().clone(), requests: Arc::clone(services.requests()), present: Some(present.clone()) };
    let mut fresh = Held::new(session, serves, granted);
    fresh.status = told;
    let mut lent = Lent::new(fresh, wire);
    let mut home = None;
    let ended = loop {
        let work = match next_work(&mut lent, (services, present), login.user.as_deref()).await {
            Ok(Next::Work(work)) => work,
            Ok(Next::Terminate) => break Ok(()),
            Ok(Next::Reset) => match renew::reset(&mut lent, (services, present), &login).await {
                Ok(()) => continue,
                Err(e) => break Err(e),
            },
            Ok(Next::ChangeUser { user, mechanism, initial, role }) => {
                let asked = (user, mechanism, initial, role);
                let changed = renew::change_user(&mut lent, (services, present, peer), &mut login, asked).await;
                running = Running::new(services, present, login.user.as_deref());
                match changed {
                    Ok(()) => continue,
                    Err(e) => break Err(e),
                }
            }
            Err(e) => break Err(e),
        };
        let watch = lent.wire.watch();
        let (loan, running, limits) = (Loan::new(&slot, lent), running.clone(), limits(services));
        // The work is not waited for. The loan comes back once the request
        // is answered, with the fast client's requests after it
        // (`Loan::run`). Until then, an operator ending the connection, or
        // its client gone, cancels what runs.
        present.queued();
        let permit = services.permit().await;
        served::homed(&mut home, services, Served { loan, work, running, permit, limits });
        lent = stopped(slot.take(), present, watch).await;
        // A read or a write that failed lost the connection.
        if let Some(failed) = lent.failed.take() {
            break Err(failed);
        }
    };
    // The home closes, once its last request is done.
    drop(home);
    let Lent { held, wire: returned, .. } = lent;
    let ended = match ended {
        Ok(()) => terminated(services, held).await,
        Err(e) => end(services, held).await.and(Err(e)),
    };
    (returned, ended)
}

/// Ends `held`'s session on a worker as SESSION.COMMIT_AT_END says, since
/// its client terminated it [ISO/IEC 9075:1992 §20.1 GR2a]. A transaction a
/// conflict or a rollback failed a statement of is rolled back whatever the
/// setting says (RULES.md D1415). A commit that fails, as a deferred
/// constraint not satisfied makes it, is the client's error.
async fn terminated(services: &Services, mut held: Held) -> Result<()> {
    services
        .run(move || {
            held.abandon_copy();
            held.session.end()
        })
        .await?
}

/// Ends `held`'s session on a worker and rolls it back, as it ended
/// unexpectedly [ISO/IEC 9075:1992 §20.1 GR2a].
async fn end(services: &Services, held: Held) -> Result<()> {
    services
        .run(move || {
            // A failed rollback has marked its tables damaged (RULES.md
            // D19), and nothing is left for the client.
            let _ = held.session.rollback();
        })
        .await
}
