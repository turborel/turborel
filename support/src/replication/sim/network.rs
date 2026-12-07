//! The simulator's network. Each replica has a [`Link`], the simulator's
//! [`Transport`]. The network delays, drops, duplicates and reorders its
//! frames, and cuts them off by partitions, by its seed's chances. A
//! partition parts two sides, or cuts links one way each, so it may have
//! any shape. A replica made again at a new address is not reached by the
//! others until each one's link to it is made again (`Network::moved`).

use turborel_replication::SILENT_TICKS;

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use turborel::error::{Code, Result, SqlError};
use turborel_replication::{Capabilities, Configuration, ReplicaId, Transport};

use super::rng::Rng;
use super::speech::Speech;

/// The ticks the server's transport gives an attempt to connect, and waits
/// after one fails (`RETRY_TICKS` of its `replication/net.rs`).
const ATTEMPT_TICKS: u64 = 3;

/// A replica's end of the network. What it sends waits in its outbox
/// until the simulator takes it into the network. It links the members
/// of every configuration it was told. Each stays linked once linked,
/// because a replica that left is still told the epoch started, and asks
/// after it.
pub struct Link {
    members: Mutex<Vec<ReplicaId>>,
    outbox: Mutex<Vec<(ReplicaId, Vec<u8>)>>,
    /// \[DESIGN\] The replica it is, and what the run's replicas offer
    /// (`sim/speech.rs`), if they offer anything.
    speech: Option<(ReplicaId, Speech)>,
    /// \[DESIGN\] Frames withheld from a member whose link does not
    /// speak them.
    strays: AtomicU64,
}

impl Link {
    /// The link of a replica of a group of `members`.
    pub fn new(members: &[ReplicaId]) -> Link {
        Link { members: Mutex::new(members.to_vec()), outbox: Mutex::new(Vec::new()), speech: None, strays: AtomicU64::new(0) }
    }

    /// \[DESIGN\] The link, of replica `me`, speaking to each member what
    /// both offer by `speech`.
    #[must_use]
    pub fn speaking(self, me: ReplicaId, speech: Speech) -> Link {
        Link { speech: Some((me, speech)), ..self }
    }

    /// \[DESIGN\] The frames withheld, as a member's link did not speak
    /// them.
    pub fn strays(&self) -> u64 {
        self.strays.load(Ordering::Relaxed)
    }

    /// The frames sent since last taken, in order.
    pub fn take(&self) -> Vec<(ReplicaId, Vec<u8>)> {
        std::mem::take(&mut *self.outbox.lock().unwrap())
    }
}

impl Transport for Link {
    fn send(&self, to: ReplicaId, frame: &[u8]) -> Result<()> {
        if !self.members.lock().unwrap().contains(&to) {
            return Err(SqlError::new(Code::Api, format!("[EXTENSION] RULES.md D57: replica {} is no member of the group", to.0)));
        }
        if !self.capabilities(to).is_none_or(|spoken| spoken.carries(frame)) {
            self.strays.fetch_add(1, Ordering::Relaxed);
            return Ok(());
        }
        self.outbox.lock().unwrap().push((to, frame.to_vec()));
        Ok(())
    }

    fn members(&self) -> Vec<ReplicaId> {
        self.members.lock().unwrap().clone()
    }

    fn reconfigure(&self, configuration: &Configuration) -> Result<()> {
        let mut members = self.members.lock().unwrap();
        let new: Vec<ReplicaId> = configuration.iter().map(|m| m.id).filter(|id| !members.contains(id)).collect();
        members.extend(new);
        members.sort_unstable();
        Ok(())
    }

    fn capabilities(&self, member: ReplicaId) -> Option<Capabilities> {
        self.speech.map(|(me, speech)| speech.between(me, member))
    }
}

/// A frame on its way.
#[derive(Debug, Clone)]
struct Flight {
    due: u64,
    from: ReplicaId,
    to: ReplicaId,
    frame: Vec<u8>,
}

/// The chances of the network, per frame sent.
#[derive(Debug, Clone, Copy)]
pub struct Weather {
    /// Per mille of frames lost.
    pub drop: u32,
    /// Per mille of frames delivered twice.
    pub duplicate: u32,
    /// The most moments a frame takes. The least is 1.
    pub delay: u64,
    /// Per mille of frames held up, each up to `late_delay` moments.
    pub late: u32,
    /// The most moments a frame held up takes.
    pub late_delay: u64,
}

/// Frames on their way, and the partition, if any.
#[derive(Debug, Default)]
pub struct Network {
    flights: Vec<Flight>,
    /// The replicas on one side of a partition, until a moment. Frames
    /// between the sides are lost.
    partition: Option<(Vec<ReplicaId>, u64)>,
    /// Links cut one way, each from a replica to another until a moment,
    /// so a partition of any shape is the links it cuts (RULES.md D1881).
    cuts: Vec<(ReplicaId, ReplicaId, u64)>,
    /// Links from a replica to one made again at a new address, each lost
    /// until a moment, kept as the faults stop, as they are the links'.
    moved: Vec<(ReplicaId, ReplicaId, u64)>,
}

impl Network {
    /// Sends `frame` from `from` to `to` at `now`, by `weather`.
    pub fn send(&mut self, rng: &mut Rng, weather: Weather, now: u64, (from, to, frame): (ReplicaId, ReplicaId, Vec<u8>)) {
        if rng.chance(weather.drop) {
            return;
        }
        let copies: u32 = if rng.chance(weather.duplicate) { 2 } else { 1 };
        for _ in 0..copies {
            let most = if rng.chance(weather.late) { weather.late_delay } else { weather.delay };
            let due = now + rng.between(1, most);
            self.flights.push(Flight { due, from, to, frame: frame.clone() });
        }
    }

    /// The frames due by `now`, taken, in the order sent. Those across the
    /// partition are lost.
    pub fn arrivals(&mut self, now: u64) -> Vec<(ReplicaId, ReplicaId, Vec<u8>)> {
        if self.partition.as_ref().is_some_and(|(_, until)| *until <= now) {
            self.partition = None;
        }
        self.cuts.retain(|(_, _, until)| *until > now);
        let (due, waiting): (Vec<Flight>, Vec<Flight>) = self.flights.drain(..).partition(|f| f.due <= now);
        self.flights = waiting;
        self.moved.retain(|&(_, _, until)| until > now);
        let lost = |f: &Flight| self.moved.iter().any(|&(from, to, _)| (from, to) == (f.from, f.to));
        due.into_iter().filter(|f| !self.across(f.from, f.to) && !lost(f)).map(|f| (f.from, f.to, f.frame)).collect()
    }

    /// Whether a partition parts `a` from `b`, or a cut stops what `a`
    /// sends `b`.
    fn across(&self, a: ReplicaId, b: ReplicaId) -> bool {
        let cut = self.cuts.iter().any(|(from, to, _)| *from == a && *to == b);
        cut || self.partition.as_ref().is_some_and(|(side, _)| side.contains(&a) != side.contains(&b))
    }

    /// Cuts the link from `from` to `to` until `until`. Frames already on
    /// their way are lost if they arrive before then.
    pub fn cut(&mut self, from: ReplicaId, to: ReplicaId, until: u64) {
        self.cuts.push((from, to, until));
    }

    /// Replica `to`, down since `down` and made again at `now` at a new
    /// address, its old one dropping every packet. Each link to it from a
    /// replica of `from` went silent at `down`, and its frames are lost
    /// until it is made again. It is found dead after `SILENT_TICKS` ticks
    /// of `tick` moments. An attempt to make it again follows a tick later,
    /// and another every two attempts' time, as one to the old address
    /// fails at the end of its time and the next waits as long. The first
    /// attempt at `now` or after resolves `to`'s name afresh and reaches it.
    pub fn moved(&mut self, to: ReplicaId, from: &[ReplicaId], (down, now): (u64, u64), tick: u64) {
        let mut made = down.saturating_add((SILENT_TICKS + 1).saturating_mul(tick));
        while made < now {
            made = made.saturating_add(2 * ATTEMPT_TICKS * tick);
        }
        self.moved.extend(from.iter().map(|&sender| (sender, to, made)));
    }

    /// \[DESIGN\] Replica `to` hears none of `from` until `until`, while
    /// they hear it (`Faults::deaf`).
    pub fn deafen(&mut self, to: ReplicaId, from: &[ReplicaId], until: u64) {
        self.moved.extend(from.iter().filter(|&&sender| sender != to).map(|&sender| (sender, to, until)));
    }

    /// Whether any link is lost, to a member deaf or made again.
    pub fn losing(&self) -> bool {
        !self.moved.is_empty()
    }

    /// Parts `side` from the rest until `until`.
    pub fn partition(&mut self, side: Vec<ReplicaId>, until: u64) {
        self.partition = Some((side, until));
    }

    /// Ends any partition and every cut, and loses no more frames to them.
    pub fn heal(&mut self) {
        self.partition = None;
        self.cuts.clear();
    }

    /// Whether a link is cut.
    pub fn cutting(&self) -> bool {
        !self.cuts.is_empty()
    }

    /// Whether a partition stands.
    pub fn parted(&self) -> bool {
        self.partition.is_some()
    }
}
