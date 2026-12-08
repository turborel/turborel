//! \[TOOL\] The ranges of a spanning database in one process, for tests
//! (RULES.md D3773, D3788). Each range is a database, and a link to its
//! writer is a pair of channels whose far end a thread serves with
//! `Database::serve_branch`, as the server's range link would. One
//! counting clock stands for every range's hybrid clock, which keeps its
//! readings rising across them all. A test may lose every link at once,
//! as a coordinator's crash loses them, or the link the next message of a
//! kind is sent on, as a link cut as it is sent, or the link a range's
//! next answer of a kind is sent on. The ranges count the
//! messages the coordinator sends, and may hold each one a while before
//! it goes, as a link of that delay would. A test may run something just
//! before a message of a kind goes, as another node does at that moment.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread;
use std::time::Duration;

use turborel::db::Database;
use turborel::error::{Code, Result, SqlError};
use turborel::span::{BranchLink, Ranger};

/// \[TOOL\] The least and most waits between asks of a branch's decision,
/// a millisecond and 64 of them, short as the links are a process's own;
/// a test asks through `Database::run_due` and waits on neither.
const OUTCOME_WAITS: (Duration, Duration) = (Duration::from_millis(1), Duration::from_millis(64));

/// \[TOOL\] One end of a link of channels.
pub struct End {
    out: Mutex<Option<mpsc::Sender<Vec<u8>>>>,
    heard: Mutex<mpsc::Receiver<Vec<u8>>>,
}

impl End {
    /// Closes its side, so the other end hears the link lost.
    pub fn close(&self) {
        *self.out.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

/// The error of a link lost, SQLCODE -919.
fn lost() -> SqlError {
    SqlError::new(Code::Connection, "the link closed")
}

impl BranchLink for End {
    fn send(&self, message: Vec<u8>) -> Result<()> {
        match &*self.out.lock().unwrap_or_else(PoisonError::into_inner) {
            Some(out) => out.send(message).map_err(|_| lost()),
            None => Err(lost()),
        }
    }

    fn recv(&self, wait: Duration) -> Result<Option<Vec<u8>>> {
        match self.heard.lock().unwrap_or_else(PoisonError::into_inner).recv_timeout(wait) {
            Ok(message) => Ok(Some(message)),
            Err(mpsc::RecvTimeoutError::Timeout) => Ok(None),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(lost()),
        }
    }
}

/// \[TOOL\] The two ends of a link.
pub fn link() -> (End, End) {
    let (to_far, from_near) = mpsc::channel();
    let (to_near, from_far) = mpsc::channel();
    let near = End { out: Mutex::new(Some(to_far)), heard: Mutex::new(from_far) };
    (near, End { out: Mutex::new(Some(to_near)), heard: Mutex::new(from_near) })
}

/// \[TOOL\] A ranger of range `own` whose clock counts, which opens no
/// link. A writer serving a branch reads and moves it.
#[derive(Default)]
pub struct Counting {
    own: u64,
    clock: AtomicU64,
}

impl Counting {
    /// A clock of range `own` at 0.
    pub fn new(own: u64) -> Counting {
        Counting { own, clock: AtomicU64::new(0) }
    }
}

impl Ranger for Counting {
    fn own(&self) -> u64 {
        self.own
    }

    fn open(&self, _range: u64) -> Result<Box<dyn BranchLink>> {
        Err(lost())
    }

    fn now(&self) -> u64 {
        self.clock.fetch_add(1, Ordering::SeqCst).saturating_add(1)
    }

    fn saw(&self, at: u64) {
        self.clock.fetch_max(at, Ordering::SeqCst);
    }

    fn outcome_waits(&self) -> (Duration, Duration) {
        OUTCOME_WAITS
    }
}

/// A link's near end and the thread serving its far end's branch.
type Served = (Arc<End>, thread::JoinHandle<Result<()>>);

/// \[TOOL\] The ranges of one spanning database in this process, as the
/// module's documentation says, seen from the node writing range `own`.
pub struct LocalRanges {
    clock: Arc<Counting>,
    ranges: Mutex<BTreeMap<u64, Database>>,
    /// The near end of each link opened and not yet lost, and its
    /// serving thread.
    links: Mutex<Vec<Served>>,
    /// The messages sent, and the microseconds each is held first.
    sent: Arc<Sent>,
}

/// The messages a node sent its links, and their delay.
#[derive(Default)]
struct Sent {
    count: AtomicU64,
    delay_micros: AtomicU64,
    /// The kind of the next message whose link is lost as it is sent, 0
    /// for none.
    cut: AtomicU8,
    /// The kind of the next answer of a range whose link is lost as it is
    /// sent, 0 for none.
    answer_cut: AtomicU8,
    /// What runs just before the next message whose bytes begin so is
    /// sent, once.
    before: Mutex<Option<Before>>,
}

/// The first bytes of a message, and what runs just before it is sent.
type Before = (Vec<u8>, Box<dyn FnOnce() + Send>);

impl LocalRanges {
    /// The ranges seen from range `own`'s writer, none held yet.
    pub fn new(own: u64) -> Arc<LocalRanges> {
        Arc::new(LocalRanges {
            clock: Arc::new(Counting::new(own)),
            ranges: Mutex::default(),
            links: Mutex::default(),
            sent: Arc::default(),
        })
    }

    /// Takes `db` as range `range`'s writer's database.
    pub fn hold(&self, range: u64, db: &Database) {
        self.ranges.lock().unwrap_or_else(PoisonError::into_inner).insert(range, db.clone());
    }

    /// Lets go of range `range`'s writer, so a link to it is refused, as
    /// one to a writer that is down is.
    pub fn release(&self, range: u64) {
        self.ranges.lock().unwrap_or_else(PoisonError::into_inner).remove(&range);
    }

    /// The messages sent on its links so far.
    pub fn messages(&self) -> u64 {
        self.sent.count.load(Ordering::SeqCst)
    }

    /// Holds each message sent from now on `delay` before it goes, so a
    /// round trip takes that much more, as on a link of that delay.
    pub fn delay(&self, delay: Duration) {
        let micros = u64::try_from(delay.as_micros()).unwrap_or(u64::MAX);
        self.sent.delay_micros.store(micros, Ordering::SeqCst);
    }

    /// Loses the link the next message of kind `kind` is sent on, in its
    /// place, as a link cut as the message is sent: the sender is told the
    /// link was lost, and the branch hears it closed.
    pub fn cut_at(&self, kind: u8) {
        self.sent.cut.store(kind, Ordering::SeqCst);
    }

    /// Loses the link a range's next answer of kind `kind` is sent on, in
    /// its place, as a link cut as the answer is sent: the range is told
    /// the link was lost, and the node hears it closed.
    pub fn cut_answer_at(&self, kind: u8) {
        self.sent.answer_cut.store(kind, Ordering::SeqCst);
    }

    /// Runs `act` once, just before the next message whose bytes begin
    /// with `prefix` is sent, as something another node does at that
    /// moment.
    pub fn before_sending(&self, prefix: Vec<u8>, act: impl FnOnce() + Send + 'static) {
        *self.sent.before.lock().unwrap_or_else(PoisonError::into_inner) = Some((prefix, Box::new(act)));
    }

    /// Loses every link opened, as a coordinator's crash does, and gives
    /// how each branch's service ended.
    pub fn lose_links(&self) -> Vec<Result<()>> {
        let links: Vec<_> = self.links.lock().unwrap_or_else(PoisonError::into_inner).drain(..).collect();
        links
            .into_iter()
            .map(|(end, served)| {
                end.close();
                drop(end);
                served.join().unwrap_or_else(|_| Err(SqlError::new(Code::Api, "a branch's thread panicked")))
            })
            .collect()
    }
}

/// A link's near end, shared with the ranges that keep it to lose it,
/// and their count of messages sent.
struct Shared(Arc<End>, Arc<Sent>);

impl BranchLink for Shared {
    fn send(&self, message: Vec<u8>) -> Result<()> {
        self.1.count.fetch_add(1, Ordering::SeqCst);
        let delay = self.1.delay_micros.load(Ordering::SeqCst);
        if delay > 0 {
            thread::sleep(Duration::from_micros(delay));
        }
        let due = {
            let mut before = self.1.before.lock().unwrap_or_else(PoisonError::into_inner);
            before.take_if(|(prefix, _)| message.starts_with(prefix))
        };
        if let Some((_, act)) = due {
            act();
        }
        let kind = message.first().copied().unwrap_or(0);
        if kind != 0 && self.1.cut.compare_exchange(kind, 0, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
            self.0.close();
            return Err(lost());
        }
        self.0.send(message)
    }

    fn recv(&self, wait: Duration) -> Result<Option<Vec<u8>>> {
        self.0.recv(wait)
    }
}

/// A link's far end, which a range answers on, and the cut its answers
/// may meet.
struct Answering(End, Arc<Sent>);

impl BranchLink for Answering {
    fn send(&self, message: Vec<u8>) -> Result<()> {
        let kind = message.first().copied().unwrap_or(0);
        if kind != 0 && self.1.answer_cut.compare_exchange(kind, 0, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
            self.0.close();
            return Err(lost());
        }
        self.0.send(message)
    }

    fn recv(&self, wait: Duration) -> Result<Option<Vec<u8>>> {
        self.0.recv(wait)
    }
}

impl Ranger for LocalRanges {
    fn own(&self) -> u64 {
        self.clock.own()
    }

    fn open(&self, range: u64) -> Result<Box<dyn BranchLink>> {
        let Some(db) = self.ranges.lock().unwrap_or_else(PoisonError::into_inner).get(&range).cloned() else { return Err(lost()) };
        let (near, far) = link();
        let clock = Arc::clone(&self.clock);
        let answering = Answering(far, Arc::clone(&self.sent));
        let served = thread::spawn(move || db.serve_branch(&answering, &*clock));
        let near = Arc::new(near);
        self.links.lock().unwrap_or_else(PoisonError::into_inner).push((Arc::clone(&near), served));
        Ok(Box::new(Shared(near, Arc::clone(&self.sent))))
    }

    fn now(&self) -> u64 {
        self.clock.now()
    }

    fn saw(&self, at: u64) {
        self.clock.saw(at);
    }

    fn outcome_waits(&self) -> (Duration, Duration) {
        OUTCOME_WAITS
    }
}
