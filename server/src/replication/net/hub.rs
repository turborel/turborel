//! \[EXTENSION\] The one listener of a node of the cluster's services
//! (RULES.md D3103). A log node is a member of many groups, one a range,
//! and a page node serves many, each over one address. So the hub takes
//! every connection. A member's link names its group in its offer
//! (RULES.md D1683), and the hub hands it to that group's transport, which
//! reads it as its own listener would. A client's link begins with the
//! service's hello, `TBSERV`, and carries its requests, each a frame
//! answered by a frame (`turborel_replication::service`). A compute node's
//! hub takes the range links of the other writers of its spanning database
//! too, which begin with `TBSPAN` (`replication/spans.rs`, RULES.md D3788).
//!
//! A request is answered on a thread that may block, as a sync waits for
//! its position to commit. A link's requests are answered in order, and a
//! client wanting more at once opens more links.
//!
//! A follower's hub takes a part's links too, each beginning with the
//! parts' hello, `TBPART`, and an offer naming its range, answered with the
//! follower's own, and then carrying a part of a query of the range's
//! writer, as a member of a replica group serves one (`replication/parts.rs`,
//! RULES.md D3741).
//!
//! A link secured by TLS is taken only for the ranges the certificates at
//! both its ends bind (`cluster/bound.rs`, RULES.md D3590), and only for
//! what the role the asker's names asks (`cluster/roles.rs`, RULES.md
//! D3761). A member's link so refused is told once, and a request so
//! refused is answered UNBOUND. A hub CLOSED to certificates naming no
//! role is made only over TLS (RULES.md D3760). A page node's claim,
//! appends and syncs, a compute node's requests otherwise, are taken only
//! as its seed's, which the hub keeps (`cluster/roles/seeds.rs`, RULES.md
//! D3881).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio::runtime::Handle;
use tokio::task::JoinHandle;
use turborel::db::Database;
use turborel::diagnostics::{Event, ReplicaChange};
use turborel::error::{Code, Result, SqlError};
use turborel_replication::service::{Answer, Refusal, Request};
use turborel_replication::{Capabilities, ReplicaId};

use super::super::member_tls::Security;
use super::super::parts::{self, Serving, Timing};
use super::super::spans::Spanning;
use super::frames::{Pieces, write_message};
use super::queue::Counter;
use super::{HELLO, TcpTransport, hello, host_and_port, refused, sockets};
use crate::cluster::bound::{Binding, Bindings};
use crate::cluster::roles::seeds::Seeds;
use crate::cluster::roles::{self, Admission, Roles};
use crate::listening::addresses;

/// \[EXTENSION\] The hello of a client's link to a service, its name and
/// version.
pub const SERVICE_HELLO: &[u8; 8] = b"TBSERV\0\x01";

/// \[EXTENSION\] What a node behind a hub serves.
pub trait Serve: Send + Sync {
    /// The answer to a client's `request`. It may block, as a sync waits.
    fn answer(&self, request: &Request) -> Answer;
    /// The transport of `group`, whose member's link the hub took. None if
    /// the node holds no member of it. It may wait for the node's groups,
    /// which a group being opened holds, so the hub asks it on a blocking
    /// thread.
    fn transport(&self, group: u64) -> Option<Arc<TcpTransport>>;
    /// \[EXTENSION\] The database that serves a part of a query of
    /// `group`, if the node takes parts of it, as a follower does
    /// (RULES.md D3741).
    fn parted(&self, _group: u64) -> Option<Database> {
        None
    }
}

/// \[EXTENSION\] A node's listener for its groups' links and its clients'.
pub struct Hub {
    listen: String,
    security: Option<Security>,
    /// Whether CLUSTER.CERTIFICATES is CLOSED (RULES.md D3760).
    closed: bool,
    tick: Duration,
    serve: Arc<dyn Serve>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
    /// The transports that took a link, by group, which a stop ends.
    taken: Mutex<BTreeMap<u64, Arc<TcpTransport>>>,
    /// The groups held by no member here whose links were refused and told
    /// once, until one is held. A peer links again every few ticks, so the
    /// refusal is told once, not at each try.
    unheld: Mutex<BTreeSet<u64>>,
    /// The groups whose links were refused as a certificate does not bind
    /// them or name a member's role, told once, as a peer links again
    /// every few ticks.
    unbound: Mutex<BTreeSet<u64>>,
    /// \[EXTENSION\] The claims page nodes' seeds took through it
    /// (RULES.md D3881).
    seeds: Arc<Seeds>,
    /// The bytes held of requests read in pieces and not yet whole,
    /// counted in the budget of the database the hub serves through
    /// (`SERVICE_RESERVATION`, RULES.md D3304).
    pieces: Counter,
    /// \[EXTENSION\] The parts it serves and how their links are kept
    /// alive, if it takes them (`with_parts`).
    parts: Option<(Arc<Serving>, Timing)>,
    /// \[EXTENSION\] The ranges of the compute node whose range links it
    /// takes, by the range each writes, a node of several ranges taking
    /// those of each at one hub (RULES.md D3788, D4127).
    spans: Mutex<BTreeMap<u64, Arc<Spanning>>>,
}

/// \[DESIGN\] What MEMORY_RESERVATIONS calls the bytes held of requests
/// read in pieces and not yet whole.
pub(super) const SERVICE_RESERVATION: &str = "replication service pieces";

impl Hub {
    /// \[EXTENSION\] The hub listening at `listen`, its links secured by
    /// `db`'s member TLS if its settings name it, serving `serve`.
    ///
    /// # Errors
    ///
    /// As `Security::of`; SQLCODE -910 if CLUSTER.CERTIFICATES is CLOSED
    /// and REPLICATION.TLS OFF, as no plain link is taken (RULES.md D3760).
    pub fn new(db: &Database, (listen, tick): (String, Duration), serve: Arc<dyn Serve>) -> Result<Hub> {
        let security = Security::of(db)?;
        let closed = roles::closed(db);
        if closed && security.is_none() {
            return Err(roles::plain());
        }
        let (tasks, taken, unheld, unbound, pieces) =
            (Mutex::default(), Mutex::default(), Mutex::default(), Mutex::default(), Counter::default());
        let seeds = Arc::default();
        Ok(Hub {
            listen,
            security,
            closed,
            tick,
            serve,
            tasks,
            taken,
            unheld,
            unbound,
            seeds,
            pieces,
            parts: None,
            spans: Mutex::default(),
        })
    }

    /// \[EXTENSION\] It, taking a part's links too, each served by the
    /// database `Serve::parted` gives (RULES.md D3741).
    #[must_use]
    pub fn with_parts(mut self) -> Hub {
        self.parts = Some((Arc::new(Serving::default()), Timing::of(self.tick)));
        self
    }

    /// \[EXTENSION\] Takes the range links of `spanning`'s range from now
    /// on (RULES.md D3788), beside those of the node's other ranges.
    pub fn take_spans(&self, spanning: Arc<Spanning>) {
        self.spans.lock().unwrap_or_else(PoisonError::into_inner).insert(spanning.range(), spanning);
    }

    /// \[EXTENSION\] Takes no more range links of range `range`.
    pub fn let_spans(&self, range: u64) {
        self.spans.lock().unwrap_or_else(PoisonError::into_inner).remove(&range);
    }

    /// \[EXTENSION\] Listens on `runtime` at every address its name gives,
    /// as a client dialling the name tries each, what happens told through
    /// `db` (RULES.md D3103).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if its address is malformed, -915 if it can listen at
    /// none of them.
    pub fn serve(self: &Arc<Self>, runtime: &Handle, db: &Database) -> Result<()> {
        self.pieces.count_in(&db.memory_budget()?, SERVICE_RESERVATION)?;
        if let Some((serving, _)) = &self.parts {
            serving.count_in(&db.memory_budget()?)?;
            serving.bound_links(crate::replication::link_bytes(db));
        }
        let (host, port) = host_and_port(&self.listen)?;
        let mut failed = refused(&format!("{} names no address", self.listen));
        let mut listening = false;
        for address in addresses(&host, port)? {
            let listener = match runtime.block_on(TcpListener::bind(address)) {
                Ok(listener) => listener,
                Err(e) => {
                    failed = SqlError::new(Code::Io, format!("[EXTENSION] RULES.md D3103: cannot listen at {address}: {e}"));
                    continue;
                }
            };
            let (accepting, telling) = (Arc::clone(self), db.clone());
            let task = runtime.spawn(async move { accepting.accept_all(listener, telling).await });
            self.tasks.lock().unwrap_or_else(PoisonError::into_inner).push(task);
            listening = true;
        }
        if listening { Ok(()) } else { Err(failed) }
    }

    /// \[EXTENSION\] Stops listening and reading, every link ended.
    pub fn stop(&self) {
        for task in self.tasks.lock().unwrap_or_else(PoisonError::into_inner).drain(..) {
            task.abort();
        }
        self.taken.lock().unwrap_or_else(PoisonError::into_inner).clear();
        if let Some((serving, timing)) = &self.parts {
            serving.stop(timing.lost());
        }
    }

    /// Takes connections until stopped, each read on a task of its own.
    async fn accept_all(self: Arc<Self>, listener: TcpListener, db: Database) {
        loop {
            let (stream, peer) = match sockets::accepted(&listener, self.tick).await {
                Ok(accepted) => accepted,
                Err(e) => {
                    if e.kind() != std::io::ErrorKind::Interrupted {
                        tokio::time::sleep(self.tick).await;
                    }
                    continue;
                }
            };
            let (reading, telling) = (Arc::clone(&self), db.clone());
            let task = tokio::spawn(async move {
                let read = match stream {
                    Ok(stream) => reading.read_all(stream).await,
                    Err(why) => Err(why),
                };
                // A refusal told already reads as no reason.
                if let Err(why) = read
                    && !why.is_empty()
                {
                    telling.tell(&Event::Replica { change: ReplicaChange::ConnectionRefused { peer: peer.to_string(), why } });
                }
            });
            let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
            tasks.retain(|t| !t.is_finished());
            tasks.push(task);
        }
    }

    /// Reads a connection, secured if the links are, and taken as the
    /// certificates at its two ends say (RULES.md D3590, D3761). A plain
    /// one is taken only by a hub OPEN, as `new` makes no other.
    async fn read_all(&self, stream: TcpStream) -> std::result::Result<(), String> {
        match &self.security {
            Some(security) => {
                let secured = security.acceptor().accept(stream).await.map_err(|e| format!("TLS refused: {e}"))?;
                // Mutual TLS has the peer present a certificate, so one
                // missing binds the link to nothing and names no role.
                let presented = secured.get_ref().1.peer_certificates().and_then(<[_]>::first);
                let peer = presented.map_or_else(|| Binding::Ranges(BTreeSet::new()), |c| Binding::of(c));
                let roles = presented.map_or_else(|| Roles::Named(BTreeSet::new()), |c| Roles::of(c));
                let bindings = Bindings { own: Binding::of(&security.own_certificate()), peer };
                self.route(secured, &Admission { bindings, roles, closed: self.closed }).await
            }
            None => self.route(stream, &Admission::OPEN).await,
        }
    }

    /// Reads the hello of `stream`, and hands it to its group's transport
    /// or answers its requests, as `admission` allows. A member's link for
    /// a group held by no member here is refused, told the first time and
    /// then with no reason, an empty one, until the group is held. One for
    /// a group a certificate does not bind, or of an asker whose
    /// certificate names no member's role, is refused, told the first time.
    async fn route<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
        &self,
        mut stream: S,
        admission: &Admission,
    ) -> std::result::Result<(), String> {
        let mut bytes = [0_u8; hello::LEN];
        stream.read_exact(&mut bytes).await.map_err(|e| format!("no hello: {e}"))?;
        let (name, from) = hello::read_hello(&bytes);
        if name == SERVICE_HELLO.as_slice() {
            return self.answer_all(stream, admission).await;
        }
        if name == parts::HELLO.as_slice() {
            return self.part(stream, from, admission).await;
        }
        if name == super::super::spans::HELLO.as_slice() {
            let mut asked = [0_u8; 8];
            stream.read_exact(&mut asked).await.map_err(|e| format!("a range link names no range: {e}"))?;
            let asked = u64::from_le_bytes(asked);
            let spanning = self.spans.lock().unwrap_or_else(PoisonError::into_inner).get(&asked).cloned();
            let spanning = spanning.ok_or_else(|| format!("a range link asked range {asked}, which this node does not write"))?;
            return spanning.taken(stream, admission).await;
        }
        if name != HELLO.as_slice() {
            return Err("not a hello of a member or a client of the cluster".to_owned());
        }
        let offered = hello::offered(&mut stream).await?;
        let group = offered.0.map_or(hello::ONE_GROUP, |offer| offer.group);
        if let Some(why) = admission.member(group) {
            let first = self.unbound.lock().unwrap_or_else(PoisonError::into_inner).insert(group);
            return Err(if first { format!("a member's link of group {group}: {why}") } else { String::new() });
        }
        // Finding the transport may wait while a group is opened, reading
        // its files, so it runs on a blocking thread and holds no I/O
        // thread the links need.
        let serve = Arc::clone(&self.serve);
        let found =
            tokio::task::spawn_blocking(move || serve.transport(group)).await.map_err(|e| format!("the link's thread ended: {e}"))?;
        let Some(transport) = found else {
            let first = self.unheld.lock().unwrap_or_else(PoisonError::into_inner).insert(group);
            return Err(if first { format!("this node is a member of no group {group} yet") } else { String::new() });
        };
        self.unheld.lock().unwrap_or_else(PoisonError::into_inner).remove(&group);
        self.taken.lock().unwrap_or_else(PoisonError::into_inner).insert(group, Arc::clone(&transport));
        transport.hosted_frames(stream, from, offered).await
    }

    /// Serves the part `stream` carries for the writer `from`, its hello
    /// read, if the hub takes parts of the range its offer names and
    /// `admission` allows it, a writer's of a range bound (RULES.md D3741,
    /// D3590, D3761).
    async fn part<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
        &self,
        mut stream: S,
        from: ReplicaId,
        admission: &Admission,
    ) -> std::result::Result<(), String> {
        let Some((serving, timing)) = &self.parts else { return Err("this node takes no part's link".to_owned()) };
        let (theirs, first) = hello::offered(&mut stream).await?;
        let group = theirs.map_or(hello::ONE_GROUP, |offer| offer.group);
        if let Some(why) = admission.part(group) {
            return Err(format!("a part's link of range {group}: {why}"));
        }
        let Some(db) = self.serve.parted(group) else { return Err(format!("this node takes no part of range {group}")) };
        let ours = hello::Offer { offers: Capabilities::built(), group, threads: db.part_threads().ok() };
        let spoken = hello::answer(&mut stream, ours, (from, theirs)).await?;
        parts::serve(stream, db, (*timing, serving), (spoken, first)).await;
        Ok(())
    }

    /// Answers each request `stream` carries, in order, until it ends,
    /// each a message read and written in as many pieces as its length
    /// needs (RULES.md D3304). A request `admission` does not allow is
    /// refused as UNBOUND, unanswered by the node (RULES.md D3590, D3761).
    async fn answer_all<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
        &self,
        mut stream: S,
        admission: &Admission,
    ) -> std::result::Result<(), String> {
        let mut pieces = Pieces::new(&self.pieces);
        loop {
            let frame = pieces.next(&mut stream).await.map_err(|e| format!("a client's link ended: {e}"))?;
            let answer = match Request::decode(&frame) {
                Ok(request) => self.answered(request, admission).await,
                Err(e) => Answer::Refused(Refusal::Failed(e.to_string())),
            };
            let bytes = answer.encode().map_err(|e| e.to_string())?;
            write_message(&mut stream, &bytes).await.map_err(|e| format!("an answer not written: {e}"))?;
        }
    }

    /// The answer to `request`, refused as UNBOUND if `admission` does not
    /// allow it of each group it acts on, a copy's range among them
    /// (RULES.md D3730), and otherwise the node's, on a thread of its own.
    /// A request `admission` allows only as a page node's seed is answered
    /// as the seeds take it (RULES.md D3881), and a page node's claim by a
    /// restore's order is kept as a seed's is (RULES.md D3750).
    async fn answered(&self, request: Request, admission: &Admission) -> Answer {
        let refused = admission.request(&request);
        if let Some(why) = &refused
            && !admission.seeding(&request)
        {
            return Answer::Refused(Refusal::Unbound(why.clone()));
        }
        if let Request::Drop { group } = &request {
            self.seeds.forget(*group);
        }
        let (serve, seeds) = (Arc::clone(&self.serve), Arc::clone(&self.seeds));
        let answering = move || {
            if let Some(why) = refused {
                seeds.answer(&request, &why, |asked| serve.answer(asked))
            } else if matches!(request, Request::Ordered { .. }) {
                seeds.ordered(&request, |asked| serve.answer(asked))
            } else {
                serve.answer(&request)
            }
        };
        tokio::task::spawn_blocking(answering)
            .await
            .unwrap_or_else(|e| Answer::Refused(Refusal::Failed(format!("the request's thread ended: {e}"))))
    }
}
