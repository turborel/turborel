//! \[EXTENSION\] The links of a query's parts between the members of a
//! replica group (RULES.md D1515). A node gathering a part opens a
//! connection to a member's REPLICATION.LISTEN for it, as its replication
//! links are made, secured by the same mutual TLS, so only a member of the
//! group's authorities is ever asked one or asks. It begins with a hello
//! naming this protocol, its version and the member asking, and an offer
//! of the capabilities its build has and its group, answered with the
//! member's own, as the replication link's is (`net/hello.rs`, RULES.md
//! D1680, D1683). A node offers only to a member whose group link answered
//! an offer, as one of a build before offers would refuse it. It then
//! carries the core's messages of the part (`turborel::parts::wire`), each
//! in a frame as the replication link's are, both ways, and ends as either
//! side closes it. A message whose kind needs a capability the link does
//! not speak is withheld (D1681). A message longer than the longest frame,
//! as a morsel of many rows may be, crosses in pieces, as the group link's
//! long messages do (`net/frames.rs`, RULES.md D3304). A reader of a build
//! before pieces refuses the first piece as a frame too long, as it
//! refused the whole message before, so a link writes pieces with no
//! capability asked.
//!
//! A side with nothing to send sends an empty frame each heartbeat of the
//! consensus, and a side that hears nothing for a view timeout gives the
//! link up as lost, as a backup gives up a primary it does not hear. So a
//! member partitioned away or stopped mid part is found lost within the
//! time the group itself takes to find it, and its morsels are read by
//! the node that asked (RULES.md D1519). A member asked a part serves it
//! on a blocking thread, as the asking session's authorization identifier
//! (`Database::serve_part`).

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::runtime::Handle;
use tokio::sync::mpsc as queue;
use tokio::task::JoinHandle;
use turborel::db::Database;
use turborel::error::{Code, Result, SqlError, SqlState};
use turborel::parts::{Member, PartLink, Spreader};
use turborel::span::BranchLink;
use turborel_replication::{Capabilities, ReplicaId, VrOptions};

use turborel::memory::MemoryBudget;

use super::net::{Counter, Pieces, TcpTransport, default_link_bytes, write_message};
use super::shown::Links;

/// \[DESIGN\] What a connection carrying a part begins with, the name of
/// this protocol and its version, before the asking member's number and
/// offer (`net/hello.rs`).
pub(super) const HELLO: &[u8; 8] = b"TBPART\0\x01";

/// \[DESIGN\] How a part's link is kept alive, from the consensus's ticks.
/// An empty frame goes each heartbeat, a link silent for a view timeout is
/// lost, and a member waits a heartbeat and a tick to have applied through
/// a part's snapshot, the longest a backup takes to hear of a commit and
/// apply it.
#[derive(Clone, Copy)]
pub(super) struct Timing {
    beat: Duration,
    lost: Duration,
    catch_up: Duration,
}

impl Timing {
    /// The timing of a group ticking every `tick`.
    pub(super) fn of(tick: Duration) -> Timing {
        let options = VrOptions::default();
        Timing::ticking(tick, (options.heartbeat_ticks, options.view_timeout_ticks))
    }

    /// The timing of a group ticking every `tick`, its heartbeat and its
    /// view timeout so many ticks.
    fn ticking(tick: Duration, (heartbeat, view_timeout): (u64, u64)) -> Timing {
        let ticks = |n: u64| tick.saturating_mul(u32::try_from(n).unwrap_or(u32::MAX));
        let beat = ticks(heartbeat);
        Timing { beat, lost: ticks(view_timeout), catch_up: beat.saturating_add(tick) }
    }

    /// How long a silent link takes to be lost.
    pub(super) fn lost(self) -> Duration {
        self.lost
    }
}

/// \[DESIGN\] The parts' links of a node, and how many parts it serves. A
/// node stopping ends its links, so a part it serves ends its read and a
/// part it asked reads its morsels itself, and waits for the parts it
/// serves to end before its database closes, as no transaction may be open
/// then.
#[derive(Default)]
pub(super) struct Serving {
    served: Mutex<usize>,
    ended: Condvar,
    stopping: AtomicBool,
    /// The bytes every part's link of the node holds of messages read in
    /// pieces and not yet whole (`PIECES_RESERVATION`, RULES.md D3309).
    pieces: Counter,
    /// The bytes of a message each link may hold in pieces, 0 for
    /// `default_link_bytes` (REPLICATION.LINK_BYTES, RULES.md D3921).
    most: AtomicUsize,
}

/// \[DESIGN\] What MEMORY_RESERVATIONS calls the bytes the parts' links
/// hold of messages not yet whole (RULES.md D3309).
pub(super) const PIECES_RESERVATION: &str = "replication part pieces";
impl Serving {
    /// \[DESIGN\] Bounds what each part's link holds of a message read in
    /// pieces to `bytes`, as each link between members holds no more of
    /// frames waiting (REPLICATION.LINK_BYTES, RULES.md D3309, D3921). A
    /// part's messages are morsels of rows a member sends as it reads, so a
    /// link holds one not yet whole at a time, and the links together hold
    /// no more than one each.
    pub(super) fn bound_links(&self, bytes: usize) {
        self.most.store(bytes, Ordering::Release);
    }

    /// The bytes of a message each part's link may hold in pieces.
    fn most(&self) -> usize {
        match self.most.load(Ordering::Acquire) {
            0 => default_link_bytes(),
            bytes => bytes,
        }
    }

    /// Counts a part begun, unless the node is stopping.
    pub(super) fn begin(&self) -> bool {
        let mut served = self.served.lock().unwrap_or_else(PoisonError::into_inner);
        if self.stopping.load(Ordering::Acquire) {
            return false;
        }
        *served = served.saturating_add(1);
        true
    }

    /// Counts a part ended.
    pub(super) fn end(&self) {
        let mut served = self.served.lock().unwrap_or_else(PoisonError::into_inner);
        *served = served.saturating_sub(1);
        drop(served);
        self.ended.notify_all();
    }

    /// Ends every link and waits up to `wait` for the parts served to end.
    /// A part's run looks at its link as it reads each morsel's rows, so it
    /// ends well within a link's view timeout, which bounds the wait.
    pub(super) fn stop(&self, wait: Duration) {
        let deadline = Instant::now().checked_add(wait);
        let mut served = self.served.lock().unwrap_or_else(PoisonError::into_inner);
        self.stopping.store(true, Ordering::Release);
        while *served > 0 {
            let left = deadline.and_then(|d| d.checked_duration_since(Instant::now())).unwrap_or_default();
            if left.is_zero() {
                return;
            }
            served = self.ended.wait_timeout(served, left).unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    /// \[DESIGN\] Counts what the parts' links hold of messages not yet
    /// whole in `budget` from now on (RULES.md D3309).
    ///
    /// # Errors
    ///
    /// SQLCODE -918 if the budget is already past its limit.
    pub(super) fn count_in(&self, budget: &Arc<MemoryBudget>) -> Result<()> {
        self.pieces.count_in(budget, PIECES_RESERVATION)
    }

    /// Whether the node is stopping.
    fn stopping(&self) -> bool {
        self.stopping.load(Ordering::Acquire)
    }
}

/// The error of a part's link lost (SQLCODE -919).
pub(super) fn lost(why: &str) -> SqlError {
    SqlError::new(Code::Connection, format!("[EXTENSION] a part's link was lost: {why}")).with_state(SqlState::CONNECTION_FAILURE)
}

/// \[EXTENSION\] A node's spreader. It offers the members whose
/// replication link is up, and opens a part's link to one through the
/// transport.
pub(super) struct Parts {
    transport: Arc<TcpTransport>,
    links: Arc<Links>,
    runtime: Handle,
    timing: Timing,
}

impl Parts {
    /// The spreader of the node of `transport`, whose links `links` keep,
    /// its links run on `runtime`.
    pub(super) fn new(transport: Arc<TcpTransport>, links: Arc<Links>, runtime: Handle, timing: Timing) -> Parts {
        Parts { transport, links, runtime, timing }
    }
}

impl Spreader for Parts {
    fn members(&self) -> Vec<Member> {
        let me = self.transport.me();
        self.links.up_members().into_iter().filter(|m| *m != me).map(|m| Member { id: m.0, threads: self.transport.stated(m) }).collect()
    }

    fn open(&self, member: Member) -> Result<Box<dyn PartLink>> {
        let (transport, wait) = (Arc::clone(&self.transport), self.timing.lost);
        // A member cut off may take the connection and never answer it, so
        // it is given up as a silent link is.
        let connected =
            self.runtime.block_on(async move { tokio::time::timeout(wait, transport.connect_part(ReplicaId(member.id))).await });
        let (stream, spoken) = connected.map_err(|_| lost(&format!("nothing heard for {wait:?}")))?.map_err(|why| lost(&why))?;
        Ok(Box::new(Wire::over(stream, (&self.runtime, self.timing), Arc::clone(self.transport.parts())).speaking(spoken)))
    }
}

/// \[EXTENSION\] A part's link over `stream`, a connection made to a
/// follower of a cluster's range, kept alive as `timing` says on
/// `runtime`, lost once the node of `serving` stops, speaking `spoken`
/// (RULES.md D3741).
pub(super) fn link<S: AsyncRead + AsyncWrite + Send + 'static>(
    stream: S,
    (runtime, timing): (&Handle, Timing),
    serving: Arc<Serving>,
    spoken: Capabilities,
) -> Box<dyn PartLink> {
    Box::new(Wire::over(stream, (runtime, timing), serving).speaking(spoken))
}

/// \[EXTENSION\] A part's link over a connection, its frames read and
/// written by tasks of the runtime and handed over through queues. A range
/// link is one too, carrying a branch's messages (`spans.rs`).
pub(super) struct Wire {
    out: queue::UnboundedSender<Vec<u8>>,
    heard: Mutex<mpsc::Receiver<std::result::Result<Vec<u8>, String>>>,
    tasks: [JoinHandle<()>; 2],
    serving: Arc<Serving>,
    /// \[DESIGN\] What the link speaks, as its hello agreed (RULES.md
    /// D1680).
    spoken: Capabilities,
    /// Whether a link speaking a set may carry a message, by the kinds of
    /// its own protocol's messages.
    carries: fn(Capabilities, &[u8]) -> bool,
}

impl Wire {
    /// The link over `stream`, kept alive as `timing` says, lost once the
    /// node of `serving` stops.
    pub(super) fn over<S: AsyncRead + AsyncWrite + Send + 'static>(
        stream: S,
        (runtime, timing): (&Handle, Timing),
        serving: Arc<Serving>,
    ) -> Wire {
        Wire::after(stream, (runtime, timing), serving, None)
    }

    /// The link over `stream`, as `over` makes it, `first` heard on it
    /// before the rest, a message of an asking member of a build before
    /// offers read with its hello (`net/hello.rs`).
    pub(super) fn after<S: AsyncRead + AsyncWrite + Send + 'static>(
        stream: S,
        (runtime, timing): (&Handle, Timing),
        serving: Arc<Serving>,
        first: Option<Vec<u8>>,
    ) -> Wire {
        let (mut reading, mut writing) = tokio::io::split(stream);
        let (out, mut sent) = queue::unbounded_channel::<Vec<u8>>();
        let (tell, heard) = mpsc::channel();
        let writer = runtime.spawn(async move {
            loop {
                let frame = match tokio::time::timeout(timing.beat, sent.recv()).await {
                    Ok(Some(frame)) => frame,
                    Ok(None) => return,
                    // Nothing to send this beat, so an empty frame says the
                    // link is alive.
                    Err(_) => Vec::new(),
                };
                if write_message(&mut writing, &frame).await.is_err() {
                    return;
                }
            }
        });
        let held = Arc::clone(&serving);
        let reader = runtime.spawn(async move {
            if let Some(message) = first.filter(|m| !m.is_empty())
                && tell.send(Ok(message)).is_err()
            {
                return;
            }
            // What the link holds of a message not yet whole is counted
            // with every part's link of the node, within their share.
            let mut pieces = Pieces::within(&held.pieces, held.most());
            loop {
                let frame = match tokio::time::timeout(timing.lost, pieces.next(&mut reading)).await {
                    Ok(Ok(frame)) => Ok(frame),
                    Ok(Err(e)) => Err(e.to_string()),
                    Err(_) => Err(format!("nothing heard for {:?}", timing.lost)),
                };
                let ended = frame.is_err();
                if frame.as_ref().is_ok_and(Vec::is_empty) {
                    continue;
                }
                if tell.send(frame).is_err() || ended {
                    return;
                }
            }
        });
        let carries = Capabilities::carries_part;
        Wire { out, heard: Mutex::new(heard), tasks: [writer, reader], serving, spoken: Capabilities::built(), carries }
    }

    /// \[EXTENSION\] The link, carrying a branch's messages, as a range
    /// link does (RULES.md D3788).
    pub(super) fn spanning(mut self) -> Wire {
        self.carries = Capabilities::carries_span;
        self
    }

    /// \[EXTENSION\] Takes no more messages, and waits `wait` at most for
    /// those queued to be written, so a branch's last answer reaches its
    /// asker before the connection closes (RULES.md D3788). Dropped, the
    /// link ends its tasks at once, and a message still queued is lost.
    pub(super) fn drained(&mut self, runtime: &Handle, wait: Duration) {
        let (closed, _) = queue::unbounded_channel();
        drop(std::mem::replace(&mut self.out, closed));
        let [writer, _] = &mut self.tasks;
        // The timeout is made within the runtime, whose clock it needs.
        drop(runtime.block_on(async { tokio::time::timeout(wait, writer).await }));
    }

    /// \[DESIGN\] The link, speaking `spoken` (RULES.md D1681).
    fn speaking(mut self, spoken: Capabilities) -> Wire {
        self.spoken = spoken;
        self
    }
}

impl PartLink for Wire {
    /// \[DESIGN\] Queued to be written, or withheld if the link does not
    /// speak its kind (RULES.md D1681).
    fn send(&self, message: Vec<u8>) -> Result<()> {
        if !(self.carries)(self.spoken, &message) {
            return Ok(());
        }
        self.out.send(message).map_err(|_| lost("the connection closed"))
    }

    fn recv(&self, wait: Duration) -> Result<Option<Vec<u8>>> {
        if self.serving.stopping() {
            return Err(lost("the node stopped"));
        }
        let heard = self.heard.lock().unwrap_or_else(PoisonError::into_inner);
        match heard.recv_timeout(wait) {
            Ok(Ok(message)) => Ok(Some(message)),
            Ok(Err(why)) => Err(lost(&why)),
            Err(mpsc::RecvTimeoutError::Timeout) => Ok(None),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(lost("the connection closed")),
        }
    }
}

impl BranchLink for Wire {
    fn send(&self, message: Vec<u8>) -> Result<()> {
        PartLink::send(self, message)
    }

    fn recv(&self, wait: Duration) -> Result<Option<Vec<u8>>> {
        PartLink::recv(self, wait)
    }
}

impl Drop for Wire {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

/// \[EXTENSION\] Serves the part `stream` carries, asked by a member, on
/// a blocking thread of the runtime, as `db` serves it, until either side
/// ends it. Its link speaks `spoken`, as its offer agreed, and `first` is
/// the first message of an asking member that offered nothing.
pub(super) async fn serve<S: AsyncRead + AsyncWrite + Send + 'static>(
    stream: S,
    db: Database,
    (timing, serving): (Timing, &Arc<Serving>),
    (spoken, first): (Capabilities, Option<Vec<u8>>),
) {
    if !serving.begin() {
        return;
    }
    let wire = Wire::after(stream, (&Handle::current(), timing), Arc::clone(serving), first).speaking(spoken);
    let wire: Arc<dyn PartLink> = Arc::new(wire);
    let ending = Arc::clone(serving);
    let served = tokio::task::spawn_blocking(move || {
        // A part that fails to serve has been told it ended, and its asker reads it.
        drop(db.serve_part(&wire, timing.catch_up));
        drop(wire);
        ending.end();
    });
    drop(served.await);
}

// Unit tests of a part's timing (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use tokio::io::AsyncWriteExt;
    use turborel::error::{Code, SqlError};
    use turborel::memory::MemoryBudget;
    use turborel::parts::PartLink;

    use super::super::net::{read_frame, write_frame};
    use super::{PIECES_RESERVATION, Serving, Timing, Wire};

    /// Verifies: [EXTENSION] RULES.md D1512, D1515. A member waits a
    /// heartbeat and a tick to have applied through a part's position, and
    /// a link silent a view timeout is lost. Of ticks of 50 ms, a heartbeat
    /// of 2 and a view timeout of 10, it waits 150 ms. A heartbeat of 4
    /// waits 250 ms and ticks of 20 ms wait 60 ms, so the heartbeat and the
    /// tick each count.
    #[test]
    fn a_member_waits_a_heartbeat_and_a_tick() {
        let ms = Duration::from_millis;
        let of = Timing::ticking(ms(50), (2, 10));
        assert_eq!((of.beat, of.catch_up, of.lost()), (ms(100), ms(150), ms(500)));
        assert_eq!(Timing::ticking(ms(50), (4, 10)).catch_up, ms(250), "the heartbeat counts");
        assert_eq!(Timing::ticking(ms(20), (2, 10)).catch_up, ms(60), "the tick counts");
    }

    /// How `wire` is given up, reading until it is. A frame heard comes
    /// back as its own end, and None if it goes on past a bound that only
    /// turns a hang into a failure (R-TEST-5).
    fn given_up(wire: &Wire) -> Option<Result<Vec<u8>, SqlError>> {
        let began = Instant::now();
        loop {
            match wire.recv(Duration::from_millis(10)) {
                Ok(None) => {}
                Ok(Some(heard)) => return Some(Ok(heard)),
                Err(e) => return Some(Err(e)),
            }
            if began.elapsed() > Duration::from_secs(5) {
                return None;
            }
        }
    }

    /// Verifies: [EXTENSION] RULES.md D1515, D1519. A part's link whose
    /// other side stops sending while its connection stays open, as a
    /// half open connection or a stalled member does, is given up as lost
    /// a view timeout after the last frame heard, with SQLCODE -919. A side
    /// that sends only its heartbeats is kept while it sends them, so it is
    /// given up only once the side beating has written its last.
    #[test]
    fn a_link_silent_but_open_is_lost_after_a_view_timeout() {
        let runtime = crate::runtime::runtime(Some(1)).unwrap();
        let timing = Timing::ticking(Duration::from_millis(20), (2, 10));
        let (silent_end, held_open) = tokio::io::duplex(1_usize << 16);
        let silent = Wire::over(silent_end, (runtime.handle(), timing), Arc::new(Serving::default()));
        let why = given_up(&silent).unwrap().unwrap_err();
        assert_eq!(why.code, Code::Connection, "{why:?}");
        assert!(why.msg.contains("nothing heard"), "{why:?}");
        drop(held_open);
        let (beaten_end, mut beating_end) = tokio::io::duplex(1_usize << 16);
        let beaten = Wire::over(beaten_end, (runtime.handle(), timing), Arc::new(Serving::default()));
        let beating = runtime.spawn(async move {
            for _ in 0_u32..15 {
                tokio::time::sleep(timing.beat).await;
                if write_frame(&mut beating_end, &[]).await.is_err() {
                    return None;
                }
            }
            Some(beating_end)
        });
        let then = given_up(&beaten);
        assert!(beating.is_finished(), "heartbeats keep it until the last: {then:?}");
        let held = runtime.block_on(beating).unwrap();
        assert!(held.is_some(), "the beating side wrote every heartbeat");
    }

    /// Verifies: [EXTENSION] RULES.md D3788. A range link drained before it
    /// is dropped writes every message queued before its connection
    /// closes, so a branch's last answer reaches its asker. Regression test
    /// (R-TEST-7). A link dropped as its branch ended stopped its writer at
    /// once, and its asker read the connection closed for its answer.
    #[test]
    fn a_range_link_drained_writes_every_message_queued() {
        const SENT: u32 = 50_000;
        let runtime = crate::runtime::runtime(Some(1)).unwrap();
        let timing = Timing::ticking(Duration::from_millis(200), (2, 10));
        let (near, mut far) = tokio::io::duplex(1_usize << 12);
        let reading = runtime.spawn(async move {
            let mut heard = 0_u32;
            while let Ok(frame) = read_frame(&mut far).await {
                heard += u32::from(!frame.is_empty());
            }
            heard
        });
        let mut wire = Wire::over(near, (runtime.handle(), timing), Arc::new(Serving::default())).spanning();
        let done = turborel::span::wire::Message::Done(0).encode();
        for _ in 0..SENT {
            PartLink::send(&wire, done.clone()).unwrap();
        }
        wire.drained(runtime.handle(), Duration::from_secs(30));
        drop(wire);
        assert_eq!(runtime.block_on(reading).unwrap(), SENT);
    }

    /// The bytes `budget` shows the parts' links holding, none if no
    /// reservation is theirs.
    fn held(budget: &MemoryBudget) -> Option<usize> {
        budget.reservations().into_iter().find(|(what, _)| what == PIECES_RESERVATION).map(|(_, bytes)| bytes)
    }

    /// Whether `done` comes true within 5 seconds (R-TEST-5).
    fn soon(mut done: impl FnMut() -> bool) -> bool {
        let began = Instant::now();
        while began.elapsed() < Duration::from_secs(5) {
            if done() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    /// Verifies: [DESIGN] RULES.md D3309, D3304, D3921. What a part's link
    /// holds of a message read in pieces is counted in the database's
    /// budget as `replication part pieces`. A piece that would take the
    /// message past REPLICATION.LINK_BYTES ends the link as lost, with
    /// SQLCODE -919, and what it held is counted no more. Regression test
    /// (R-TEST-7). A part's link held up to the longest message in pieces,
    /// counted nowhere.
    #[test]
    fn a_part_links_pieces_are_counted_and_bounded_by_the_link_bytes() {
        const LIMIT: usize = 1 << 20;
        const PIECE: usize = 40 << 10;
        let runtime = crate::runtime::runtime(Some(1)).unwrap();
        let timing = Timing::ticking(Duration::from_millis(200), (2, 10));
        let budget = MemoryBudget::new(LIMIT);
        let serving = Arc::new(Serving::default());
        serving.count_in(&budget).unwrap();
        serving.bound_links(PIECE.saturating_add(PIECE.div_euclid(2)));
        let (near, mut far) = tokio::io::duplex(1_usize << 20);
        let wire = Wire::over(near, (runtime.handle(), timing), Arc::clone(&serving));
        let more = u32::try_from(PIECE).unwrap() | 0x8000_0000;
        let piece = vec![7_u8; PIECE];
        runtime.block_on(async { far.write_all(&more.to_le_bytes()).await.and(far.write_all(&piece).await) }).unwrap();
        assert!(soon(|| held(&budget) == Some(PIECE)), "the first piece counted: {:?}", held(&budget));
        runtime.block_on(async { far.write_all(&more.to_le_bytes()).await.and(far.write_all(&piece).await) }).unwrap();
        let why = given_up(&wire).unwrap().unwrap_err();
        assert_eq!(why.code, Code::Connection, "{why:?}");
        assert!(why.msg.contains("REPLICATION.LINK_BYTES"), "{why:?}");
        assert!(soon(|| held(&budget) == Some(0)), "let go as the link ended: {:?}", held(&budget));
        drop(far);
    }
}
