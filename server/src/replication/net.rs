//! \[EXTENSION\] The transport between the replicas of a group (RULES.md
//! D57). It carries frames over TCP. Each member's link to each other
//! member is a connection it makes and keeps, made again after a failure.
//! The links are secured by mutual TLS. Each member presents its own
//! certificate and key, and takes only a peer whose certificate the
//! authorities of REPLICATION.CA verify (`member_tls.rs`). On one machine
//! they may go in the clear (REPLICATION.TLS OFF).
//!
//! A connection begins with a hello naming the member that made it, the
//! capabilities its build offers and its group, and the member that takes
//! it answers with the set both have (`net/hello.rs`, D1680, D1683). It
//! then carries frames, each its length and then its bytes, those that
//! need a capability the link lacks withheld (D1681). A listener
//! takes the connections of the other members at REPLICATION.LISTEN. It
//! puts each frame arrived in the driver's inbox and asks for its job
//! (`JobAsker`).
//!
//! A frame is sent without waiting, and may be lost. It waits in its
//! link's queue, shared and not copied, a newer frame of a kind replacing
//! the older, and one past the queue's bound dropped and told, as the
//! contract allows (`net/queue.rs`, RULES.md D3303). The consensus sends
//! again what it needs. A message longer than a frame crosses in pieces
//! over a link that speaks them (`net/frames.rs`, D3304). A link down
//! is made again every few ticks (`RETRY_TICKS`), and each attempt is given
//! as long, its TLS handshake within it, so both stay well within a view
//! timeout. An attempt must not run longer. Windows tries a connection to
//! a port nothing listens at again before it fails, however soon the port
//! opens. Each attempt resolves the member's name afresh, and each
//! connection has TCP keepalive on (`net/sockets.rs`, D1622).
//!
//! Each link carries heartbeats both ways, and one that hears nothing for
//! a few ticks is dropped and made again (`net/alive.rs`, RULES.md D1621).

mod alive;
mod asking;
mod frames;
pub(super) mod hello;
mod hub;
mod linked;
mod queue;
mod sending;
mod sockets;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};
use std::time::Duration;

use rustls::pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::runtime::Handle;
use tokio::task::JoinHandle;
use turborel::db::Database;
use turborel::diagnostics::{Event, ReplicaChange};
use turborel::error::{Code, Result, SqlError};
use turborel::threads::JobAsker;
use turborel_replication::capabilities::OFFERS;
use turborel_replication::driver::Inbox;
use turborel_replication::{Capabilities, Configuration, Member, ReplicaId, Transport};

pub use self::asking::{Ask, Asking, LinkSeen, client_tls, own_certificate};
pub(super) use self::frames::{Pieces, host_and_port, read_frame, within, write_frame, write_message};
use self::hello::Offer;
pub use self::hub::{Hub, SERVICE_HELLO, Serve};
use self::linked::Linked;
pub use self::linked::members_of;
pub(super) use self::queue::Counter;
use self::queue::{Queue, Queued, Sends};
use super::member_tls::Security;
use super::shown::Links;
use crate::listening::addresses;

/// \[DESIGN\] What a connection between replicas begins with, the name of
/// this protocol and its version.
const HELLO: &[u8; 8] = b"TBREPL\0\x01";
/// \[DESIGN\] The ticks a link down waits before it is made again, and
/// the ticks one attempt to connect has. Together they are well within a
/// view timeout, so a link made again as the group starts is up before the
/// backups give the primary up.
const RETRY_TICKS: u32 = 3;
/// \[DESIGN\] How long the link to a member removed by a reconfiguration
/// is kept. As it leaves, it is told the epoch started, and asks until it
/// is. It then serves nothing, and its link is let go.
const LEAVING_GRACE: Duration = Duration::from_secs(60);

/// \[EXTENSION\] The transport of a replica, as the module's documentation
/// tells.
pub struct TcpTransport {
    me: ReplicaId,
    /// The interval of the replica's ticks, by which its links beat.
    tick: Duration,
    /// How a link resolves a member's name, afresh at each attempt.
    names: sockets::Names,
    listen: String,
    security: Option<Security>,
    /// How long a link down waits before it is made again.
    retry: Duration,
    /// How a part's link is kept alive (`replication/parts.rs`).
    timing: super::parts::Timing,
    /// The parts this node serves and the links of those it asks.
    parts: Arc<super::parts::Serving>,
    /// The members linked, which a reconfiguration changes.
    linked: Mutex<Linked>,
    /// \[DESIGN\] What its links offer, and the group it is a member of
    /// (RULES.md D1680, D1683).
    offers: Capabilities,
    group: u64,
    /// \[DESIGN\] What the link to each member last agreed to speak.
    spoken: Mutex<BTreeMap<ReplicaId, Capabilities>>,
    inbox: Arc<Inbox>,
    links: Arc<Links>,
    /// \[DESIGN\] The frames waiting for every link, counted each once
    /// (RULES.md D3303).
    sends: Arc<Sends>,
    /// \[DESIGN\] The bytes of messages read in pieces and not yet whole
    /// (RULES.md D3304).
    taken: Counter,
    /// What asks for the driver's job, once it serves.
    asker: OnceLock<JobAsker>,
    /// Once serving, the runtime its tasks run on and the database told.
    serving: OnceLock<(Handle, Database)>,
    /// The task taking connections, and those reading each.
    tasks: Mutex<Vec<JoinHandle<()>>>,
    /// Itself, weakly, to spawn the tasks keeping links made later
    /// (`remember`).
    myself: OnceLock<Weak<TcpTransport>>,
}

/// An error of the transport's.
fn refused(why: &str) -> SqlError {
    SqlError::new(Code::Api, format!("[EXTENSION] RULES.md D57: {why}"))
}

impl TcpTransport {
    /// The transport of member `me` of `members`, listening at `listen`,
    /// secured by `security` if any, its frames arriving in `inbox`.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if `me` is no member.
    pub(super) fn new(
        (me, members): (ReplicaId, BTreeMap<ReplicaId, String>),
        (listen, tick): (String, Duration),
        security: Option<Security>,
        (inbox, links): (Arc<Inbox>, Arc<Links>),
    ) -> Result<TcpTransport> {
        if !members.contains_key(&me) {
            return Err(refused(&format!("REPLICATION.REPLICA {} is no member of REPLICATION.MEMBERS", me.0)));
        }
        let sends: Arc<Sends> = Arc::default();
        let mut linked = Linked::default();
        for (&member, address) in members.iter().filter(|(m, _)| **m != me) {
            linked.add(member, address.clone(), &sends);
        }
        linked.members.push(me);
        linked.members.sort_unstable();
        Ok(TcpTransport {
            me,
            tick,
            names: sockets::system_names(),
            listen,
            security,
            retry: tick.saturating_mul(RETRY_TICKS),
            timing: super::parts::Timing::of(tick),
            parts: Arc::default(),
            linked: Mutex::new(linked),
            offers: Capabilities::built(),
            group: hello::ONE_GROUP,
            spoken: Mutex::default(),
            inbox,
            links,
            sends,
            taken: Counter::default(),
            asker: OnceLock::new(),
            serving: OnceLock::new(),
            tasks: Mutex::new(Vec::new()),
            myself: OnceLock::new(),
        })
    }

    /// \[EXTENSION\] The transport of member `me` of `members`, a group
    /// `group` a node's hub hosts (RULES.md D3103), secured as `db`'s
    /// member TLS settings say, ticking every `tick`. Its frames arrive in
    /// the inbox it gives, and its links show in the `Links` it gives.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if `me` is no member; as `Security::of`.
    pub(crate) fn hosted(
        db: &Database,
        (me, members): (ReplicaId, BTreeMap<ReplicaId, String>),
        (tick, group): (Duration, u64),
    ) -> Result<(Arc<TcpTransport>, Arc<Inbox>, Arc<Links>)> {
        let inbox = Arc::new(Inbox::default());
        let links = Arc::new(Links::new(me, &members));
        let listen = members.get(&me).cloned().unwrap_or_default();
        let made = TcpTransport::new((me, members), (listen, tick), Security::of(db)?, (Arc::clone(&inbox), Arc::clone(&links)))?;
        let transport = Arc::new(made.in_group(group));
        transport.remember();
        Ok((transport, inbox, links))
    }

    /// \[EXTENSION\] Listens, and makes the links to the other members, on
    /// `runtime`. Frames arrived go to the inbox, and `asker` asks for the
    /// driver's job. What happens is told through `db`, and the frames its
    /// links hold are counted in its memory budget (RULES.md D3303, D3304).
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if it cannot listen, and -918 if the budget is already
    /// past its limit.
    pub fn serve(self: &Arc<Self>, runtime: &Handle, db: &Database, asker: JobAsker) -> Result<()> {
        let budget = db.memory_budget()?;
        self.sends.count_in(&budget)?;
        self.taken.count_in(&budget, queue::TAKEN_RESERVATION)?;
        self.parts.count_in(&budget)?;
        let (host, port) = host_and_port(&self.listen)?;
        let address = addresses(&host, port)?.into_iter().next().ok_or_else(|| refused(&format!("{} names no address", self.listen)))?;
        let listener = runtime
            .block_on(TcpListener::bind(address))
            .map_err(|e| SqlError::new(Code::Io, format!("[EXTENSION] RULES.md D57: cannot listen at {address}: {e}")))?;
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        let accepting = Arc::clone(self);
        let (db_in, asker_in) = (db.clone(), asker.clone());
        drop(self.asker.set(asker));
        drop(self.serving.set((runtime.clone(), db.clone())));
        tasks.push(runtime.spawn(async move { accepting.accept_all(listener, db_in, asker_in).await }));
        drop(tasks);
        self.keep_links();
        Ok(())
    }

    /// \[EXTENSION\] Serves as one of the groups a node's hub hosts
    /// (RULES.md D3103). It listens at nothing of its own, the hub handing
    /// it the connections of its group's members, and makes the links to
    /// the other members on `runtime`. Frames arrived go to the inbox, and
    /// `asker` asks for the driver's job. What happens is told through
    /// `db`, the node's database.
    pub(crate) fn serve_hosted(self: &Arc<Self>, runtime: &Handle, db: &Database, asker: JobAsker) {
        drop(self.asker.set(asker));
        drop(self.serving.set((runtime.clone(), db.clone())));
        self.keep_links();
    }

    /// \[EXTENSION\] It, a member of `group`, its links' offers naming
    /// that group (RULES.md D1683, D3103).
    #[must_use]
    fn in_group(mut self, group: u64) -> TcpTransport {
        self.group = group;
        self
    }

    /// Remembers itself, weakly, so a reconfiguration spawns the tasks
    /// keeping the links to the members it adds.
    pub(super) fn remember(self: &Arc<Self>) {
        drop(self.myself.set(Arc::downgrade(self)));
    }

    /// Itself, strongly, if remembered and alive.
    fn weak_self(&self) -> Option<Arc<Self>> {
        self.myself.get().and_then(Weak::upgrade)
    }

    /// A task keeping the link to each member whose queue waits for one,
    /// once the transport serves.
    fn keep_links(self: &Arc<Self>) {
        let Some((runtime, db)) = self.serving.get() else { return };
        let mut linked = self.linked.lock().unwrap_or_else(PoisonError::into_inner);
        let waiting = std::mem::take(&mut linked.waiting);
        for (member, queue) in waiting {
            let linking = Arc::clone(self);
            let telling = db.clone();
            linked.keepers.insert(member, runtime.spawn(async move { linking.link(member, queue, telling).await }));
        }
    }

    /// \[EXTENSION\] Stops listening, reading and sending. Every task is
    /// ended and its connections closed.
    pub fn stop(&self) {
        // Its parts end first, as the links they run over are ended next.
        self.parts.stop(self.timing.lost());
        for task in self.tasks.lock().unwrap_or_else(PoisonError::into_inner).drain(..) {
            task.abort();
        }
        for (_, keeper) in std::mem::take(&mut self.linked.lock().unwrap_or_else(PoisonError::into_inner).keepers) {
            keeper.abort();
        }
    }

    /// The parts this node serves and the links of those it asks.
    pub(super) fn parts(&self) -> &Arc<super::parts::Serving> {
        &self.parts
    }

    /// The address this transport listens at.
    pub fn listen(&self) -> &str {
        &self.listen
    }

    /// The member this transport is.
    pub fn me(&self) -> ReplicaId {
        self.me
    }

    /// \[EXTENSION\] Takes again the files its links present and verify
    /// the other members by, as `turboreld` asks on SIGHUP (RULES.md D1627).
    /// It returns whether it took them, and false for links in the clear.
    pub fn reload_tls(&self) -> bool {
        self.security.as_ref().is_some_and(Security::reload)
    }

    /// Takes the other members' connections, each read on a task of its
    /// own. Each task is kept to be ended with the transport, so a member
    /// connected to a node stopped connects again to the node run again. A
    /// connection not taken is told.
    async fn accept_all(self: Arc<Self>, listener: TcpListener, db: Database, asker: JobAsker) {
        loop {
            let (stream, peer) = match sockets::accepted(&listener, self.tick).await {
                Ok(accepted) => accepted,
                Err(e) => {
                    // An accept a signal interrupts is asked again at once.
                    if e.kind() != std::io::ErrorKind::Interrupted {
                        tokio::time::sleep(self.retry).await;
                    }
                    continue;
                }
            };
            let reading = Arc::clone(&self);
            let (telling, asker) = (db.clone(), asker.clone());
            let task = tokio::spawn(async move {
                let read = match stream {
                    Ok(stream) => reading.read_all(stream, &asker, &telling).await,
                    Err(why) => Err(why),
                };
                if let Err(why) = read {
                    telling.tell(&Event::Replica { change: ReplicaChange::ConnectionRefused { peer: peer.to_string(), why } });
                }
            });
            let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
            tasks.retain(|t| !t.is_finished());
            tasks.push(task);
        }
    }

    /// Reads a connection, its hello and then its frames into the inbox, or
    /// serves the part it asks (`replication/parts.rs`) as `db`.
    async fn read_all(&self, stream: TcpStream, asker: &JobAsker, db: &Database) -> std::result::Result<(), String> {
        match &self.security {
            Some(security) => {
                let secured = security.acceptor().accept(stream).await.map_err(|e| format!("TLS refused: {e}"))?;
                self.read_frames(secured, asker, db).await
            }
            None => self.read_frames(stream, asker, db).await,
        }
    }

    /// Reads the hello and frames of `stream`, and keeps it alive. A
    /// heartbeat is heard, and put in no inbox (`net/alive.rs`). A
    /// connection carrying a part is served as one (RULES.md D1515).
    async fn read_frames<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
        &self,
        mut stream: S,
        asker: &JobAsker,
        db: &Database,
    ) -> std::result::Result<(), String> {
        let mut bytes = [0_u8; hello::LEN];
        stream.read_exact(&mut bytes).await.map_err(|e| format!("no hello: {e}"))?;
        let (name, from) = hello::read_hello(&bytes);
        let part = name == super::parts::HELLO.as_slice();
        if name != HELLO.as_slice() && !part {
            return Err("not a replica's hello".to_owned());
        }
        let offered = hello::offered(&mut stream).await?;
        self.member_frames(stream, (from, part), offered, (asker, db)).await
    }

    /// \[EXTENSION\] Reads the frames of `stream`, a connection a node's
    /// hub took for this transport's group, its hello and offer read
    /// (RULES.md D3103). The transport must serve (`serve_hosted`).
    pub(super) async fn hosted_frames<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
        &self,
        stream: S,
        from: ReplicaId,
        offered: (Option<Offer>, Option<Vec<u8>>),
    ) -> std::result::Result<(), String> {
        let (Some(asker), Some((_, db))) = (self.asker.get(), self.serving.get()) else {
            return Err(format!("group {} does not serve yet", self.group));
        };
        self.member_frames(stream, (from, false), offered, (asker, db)).await
    }

    /// Reads the frames of `stream`, from member `from`, whose offer and
    /// first frame were read, into the inbox, or serves the part it asks.
    async fn member_frames<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
        &self,
        mut stream: S,
        (from, part): (ReplicaId, bool),
        (theirs, first): (Option<Offer>, Option<Vec<u8>>),
        (asker, db): (&JobAsker, &Database),
    ) -> std::result::Result<(), String> {
        if !self.linked.lock().unwrap_or_else(PoisonError::into_inner).linked(from) || from == self.me {
            return Err(format!("member {} is no other member", from.0));
        }
        self.linked.lock().unwrap_or_else(PoisonError::into_inner).offered(from, (theirs.is_some(), theirs.and_then(|t| t.threads)));
        let spoken = hello::answer(&mut stream, self.offer(), (from, theirs)).await?;
        if part {
            super::parts::serve(stream, db.clone(), (self.timing, &self.parts), (spoken, first)).await;
            return Ok(());
        }
        let take = |frame: Vec<u8>| {
            self.links.heard(from);
            if frame.is_empty() {
                return;
            }
            if let Some(ask) = super::wholes::read(&frame) {
                super::wholes::answer(db, ask);
            } else if let Some(ask) = super::owner::read(&frame) {
                super::owner::answer(db, ask);
            } else {
                self.inbox.push(from, frame);
                asker.ask();
            }
        };
        // The first frame of a member of a build before offers is its link's.
        if let Some(frame) = first {
            take(frame);
        }
        let why = alive::hear(stream, (self.tick, spoken), &self.taken, take);
        Err(format!("from member {}: {}", from.0, why.await))
    }

    /// Keeps the link to `member`. A connection is made and the frames
    /// from `queue` written to it, and it is made again a tick after it
    /// ends, as a failure or a silence ends it (`net/alive.rs`). An attempt
    /// that fails waits longer. It is told as it goes up and down. A
    /// failure to make it is told once for each reason, not at each try.
    async fn link(self: Arc<Self>, member: ReplicaId, queue: Arc<Queue>, db: Database) {
        let address = self.linked.lock().unwrap_or_else(PoisonError::into_inner).addresses.get(&member).cloned().unwrap_or_default();
        let mut told: Option<String> = None;
        loop {
            match self.connect((&address, member), (HELLO, true)).await {
                Ok((stream, spoken)) => {
                    told = None;
                    self.spoken.lock().unwrap_or_else(PoisonError::into_inner).insert(member, spoken);
                    self.links.up(member, true);
                    db.tell(&Event::Replica { change: ReplicaChange::Connected { member: member.0 } });
                    let why = alive::carry(stream, &queue, (self.tick, spoken)).await;
                    self.links.up(member, false);
                    db.tell(&Event::Replica { change: ReplicaChange::Disconnected { member: member.0, why } });
                    tokio::time::sleep(self.tick).await;
                    continue;
                }
                Err(why) => {
                    if told.as_ref() != Some(&why) {
                        db.tell(&Event::Replica { change: ReplicaChange::Disconnected { member: member.0, why: why.clone() } });
                        told = Some(why);
                    }
                }
            }
            tokio::time::sleep(self.retry).await;
        }
    }

    /// \[EXTENSION\] A connection to `member` carrying a part, its hello
    /// written and answered (RULES.md D1515, D1680), with what it speaks.
    pub(super) async fn connect_part(&self, member: ReplicaId) -> std::result::Result<(Box<dyn Stream>, Capabilities), String> {
        let address = self.linked.lock().unwrap_or_else(PoisonError::into_inner).addresses.get(&member).cloned();
        let address = address.ok_or_else(|| format!("member {} is no other member", member.0))?;
        // A member whose group link speaks no offers, of a build before
        // them, would refuse an offer as a part's message (RULES.md D1680).
        let offering = self.capabilities(member).is_some_and(|c| c.has(OFFERS));
        self.connect((&address, member), (super::parts::HELLO, offering)).await
    }

    /// \[DESIGN\] What this member offers of itself on a link (RULES.md
    /// D1680).
    fn offer(&self) -> Offer {
        // [EXTENSION] (RULES.md D1518) The threads it states are read as
        // each link opens, so a change of EXECUTOR.WORKERS is stated on the
        // next.
        let threads = self.serving.get().and_then(|(_, db)| db.part_threads().ok());
        Offer { offers: self.offers, group: self.group, threads }
    }

    /// \[EXTENSION\] The threads `member` stated in the offer of its last
    /// link opened, if it stated any (RULES.md D1518).
    pub(super) fn stated(&self, member: ReplicaId) -> Option<u32> {
        self.linked.lock().unwrap_or_else(PoisonError::into_inner).stated.get(&member).copied()
    }

    /// A connection to `member` at `address`, secured if the links are, its
    /// hello named `protocol` written and, if `offering`, its offer, with
    /// the set both have, none if it does not offer (RULES.md D1680). Its
    /// name is resolved now, and its TLS handshake and the answer to its
    /// offer are each given the time of an attempt too.
    async fn connect(
        &self,
        (address, member): (&str, ReplicaId),
        (protocol, offering): (&[u8; 8], bool),
    ) -> std::result::Result<(Box<dyn Stream>, Capabilities), String> {
        let (host, port) = host_and_port(address).map_err(|e| e.to_string())?;
        let stream = within(self.retry, address, sockets::connected(&self.names, (&host, port), self.tick)).await?;
        let mut stream: Box<dyn Stream> = match &self.security {
            Some(security) => {
                let name = ServerName::try_from(host.clone()).map_err(|e| format!("{address}: {e}"))?;
                let shaking = security.connector().connect(name, stream);
                let failed = |e: std::io::Error| std::io::Error::other(format!("TLS failed: {e}"));
                Box::new(within(self.retry, address, async { shaking.await.map_err(failed) }).await?)
            }
            None => Box::new(stream),
        };
        stream.write_all(&hello::hello(*protocol, self.me)).await.map_err(|e| format!("{address}: {e}"))?;
        if !offering {
            return Ok((stream, Capabilities::NONE));
        }
        write_frame(&mut stream, &self.offer().frame()).await.map_err(|e| format!("{address}: {e}"))?;
        let answered = hello::answered(&mut stream, self.offer(), (member, self.retry)).await;
        let answered = answered.map_err(|why| format!("{address}: {why}"))?;
        let spoken = answered.map(|(spoken, threads)| {
            self.linked.lock().unwrap_or_else(PoisonError::into_inner).state(member, threads);
            spoken
        });
        // An offer unanswered is of a member of a build before offers only
        // if that member's own connection here made none. Any other may be
        // one not yet listening behind an address that takes connections,
        // which a link speaking nothing would never find again.
        let elder = self.linked.lock().unwrap_or_else(PoisonError::into_inner).elders.contains(&member);
        match (spoken, elder) {
            (Some(spoken), _) => Ok((stream, spoken)),
            (None, true) => Ok((stream, Capabilities::NONE)),
            (None, false) => Err(format!("{address}: no answer to the offer within {:?}", self.retry)),
        }
    }
}

/// A connection's stream, secured or not.
pub(super) trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}

impl<S: AsyncRead + AsyncWrite + Unpin + Send> Stream for S {}

impl Transport for TcpTransport {
    /// Its bytes shared once, and sent as `send_shared` sends them.
    fn send(&self, to: ReplicaId, frame: &[u8]) -> Result<()> {
        self.send_shared(to, &Arc::from(frame))
    }

    /// \[DESIGN\] Queued for the link to `to`, shared and not copied, as
    /// `net/queue.rs` tells (RULES.md D3302, D3303). One dropped past the
    /// queue's bound is told as the link starts dropping. A frame to this
    /// replica itself is put in its inbox.
    fn send_shared(&self, to: ReplicaId, frame: &Arc<[u8]>) -> Result<()> {
        self.queued(to, frame)
    }

    fn members(&self) -> Vec<ReplicaId> {
        self.linked.lock().unwrap_or_else(PoisonError::into_inner).members.clone()
    }

    /// What the link to `member` last agreed, kept as it goes down, as the
    /// member is most likely of the same build once it is up again.
    fn capabilities(&self, member: ReplicaId) -> Option<Capabilities> {
        self.spoken.lock().unwrap_or_else(PoisonError::into_inner).get(&member).copied()
    }

    /// Links the members of `configuration`, each new one's link kept from
    /// now on. Those no longer named leave, linked for a while yet
    /// (`LEAVING_GRACE`), as they are told the epoch started and ask until
    /// they are. One named again is a member again.
    fn reconfigure(&self, configuration: &Configuration) -> Result<()> {
        {
            let mut linked = self.linked.lock().unwrap_or_else(PoisonError::into_inner);
            linked.let_go();
            let named: Vec<ReplicaId> = configuration.iter().map(|m| m.id).collect();
            for gone in linked.members.clone().into_iter().filter(|m| !named.contains(m) && *m != self.me) {
                linked.remove(gone);
            }
            let back: Vec<ReplicaId> = named.iter().copied().filter(|m| linked.leaving.contains_key(m)).collect();
            for member in back {
                linked.leaving.remove(&member);
                if !linked.members.contains(&member) {
                    linked.members.push(member);
                }
            }
            linked.members.sort_unstable();
            let added: Vec<&Member> = configuration.iter().filter(|m| m.id != self.me && !linked.addresses.contains_key(&m.id)).collect();
            for member in added {
                host_and_port(&member.address)?;
                linked.add(member.id, member.address.clone(), &self.sends);
            }
            if !linked.members.contains(&self.me) {
                linked.members.push(self.me);
                linked.members.sort_unstable();
            }
        }
        if let Some(me) = self.weak_self() {
            me.keep_links();
        }
        Ok(())
    }
}
