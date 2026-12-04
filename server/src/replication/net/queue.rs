//! \[DESIGN\] The queue of frames waiting for a link to a member, and the
//! count of what every link holds (RULES.md D3303).
//!
//! A frame is held as shared bytes, so one sent to several members, or
//! sent again, is held once, however many queues wait to write it. A frame
//! whose tag a newer one makes useless (`REPLACEABLE`) removes the older
//! of its tag waiting in the same queue, and is put at the end, so it
//! keeps its order after the frames before it. A queue so holds at most
//! one frame of each such tag, whatever its size, and each is let through,
//! as a view change waits on it. Every other frame counts against the
//! queue's bound (`Sends::bound`), and one that would pass it, or pass
//! `QUEUE` frames, is not queued. The first frame is always queued, so a
//! frame larger than the bound still crosses. One not queued is dropped as
//! a frame lost, which the consensus sends again, as a primary sends the
//! records past each backup's acknowledgement at every heartbeat. Drops
//! are counted, and told with their count at most once in `TOLD_EVERY`
//! for each link, so a slow link dropping frame after frame tells few
//! events.
//!
//! The bytes waiting in every queue are counted together in the
//! database's memory budget as `SENDS_RESERVATION`, each frame once
//! however many queues hold it, once the transport serves.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use tokio::sync::Notify;
use turborel::error::Result;
use turborel::memory::{DEFAULT_BUDGET, MemoryBudget, Reservation};
use turborel_replication::capabilities::replaceable;

/// \[DESIGN\] What the bytes waiting for the links are counted as in the
/// database's memory budget (RULES.md D3303).
pub(super) const SENDS_RESERVATION: &str = "replication sends";
/// \[DESIGN\] What the bytes of messages read in pieces and not yet whole
/// are counted as (RULES.md D3304).
pub(super) const TAKEN_RESERVATION: &str = "replication frames taken";
/// \[DESIGN\] The most frames that may be replaced waiting for a link.
/// Past them, frames are dropped, as a lost frame is sent again by the
/// consensus. It bounds the frames a queue holds when they are small, as
/// the bytes bound them when they are large.
pub(super) const QUEUE: usize = 4096;
/// \[DESIGN\] The share of the memory budget the frames that may not be
/// replaced, waiting for all links, hold, one part in this many, split
/// among the links (RULES.md D3303). No size is derived for it. A record
/// has no bound but a message's, and what a link drains in a heartbeat
/// depends on its network. So it is the share the default buffer pool
/// takes of the default budget (`db::POOL_BYTES` of
/// `memory::DEFAULT_BUDGET`), a share of what the operator gave the
/// database. The frames past it are those a primary sends again at the
/// next heartbeat.
pub(super) const SENDS_PART: usize = 8;

/// \[DESIGN\] Bytes held on a database's behalf, counted in its memory
/// budget as one reservation once it is known, and bounded by a share of
/// its limit, or of the default budget's before.
#[derive(Default)]
pub(in crate::replication) struct Counter {
    counted: Mutex<Count>,
}

/// The bytes a counter holds, and where they are counted.
#[derive(Default)]
struct Count {
    bytes: usize,
    budget: Option<Arc<MemoryBudget>>,
    reservation: Option<Reservation>,
}

impl Counter {
    /// Counts its bytes in `budget` as `what`, from now on.
    ///
    /// # Errors
    ///
    /// SQLCODE -918 if the budget is already past its limit.
    pub(in crate::replication) fn count_in(&self, budget: &Arc<MemoryBudget>, what: &str) -> Result<()> {
        let mut reservation = budget.reserve(0, what)?;
        let mut count = self.locked();
        reservation.resize_anyway(count.bytes);
        count.reservation = Some(reservation);
        count.budget = Some(Arc::clone(budget));
        Ok(())
    }

    /// `bytes` more held.
    pub(super) fn add(&self, bytes: usize) {
        let mut count = self.locked();
        count.bytes = count.bytes.saturating_add(bytes);
        count.note();
    }

    /// `bytes` held no more.
    pub(super) fn sub(&self, bytes: usize) {
        let mut count = self.locked();
        count.bytes = count.bytes.saturating_sub(bytes);
        count.note();
    }

    /// The bytes it holds.
    pub(super) fn bytes(&self) -> usize {
        self.locked().bytes
    }

    /// The limit of the budget it is counted in, or the default budget's.
    pub(super) fn limit(&self) -> usize {
        self.locked().budget.as_deref().map_or(DEFAULT_BUDGET, MemoryBudget::limit)
    }

    /// Its count, locked. Each change leaves it whole.
    fn locked(&self) -> std::sync::MutexGuard<'_, Count> {
        self.counted.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Count {
    /// Notes its bytes in its reservation, if counted, which takes no lock
    /// of the budget's (`Reservation::resize_anyway`).
    fn note(&mut self) {
        let bytes = self.bytes;
        if let Some(reservation) = self.reservation.as_mut() {
            reservation.resize_anyway(bytes);
        }
    }
}

/// \[DESIGN\] The frames waiting for every link of a transport, counted
/// each once, however many queues hold it (RULES.md D3303).
#[derive(Default)]
pub(super) struct Sends {
    /// How many queues hold each frame, by its bytes' address, which no
    /// other frame has while it is held.
    held: Mutex<BTreeMap<usize, usize>>,
    counter: Counter,
}

impl Sends {
    /// Counts the frames waiting in `budget`, from now on.
    ///
    /// # Errors
    ///
    /// SQLCODE -918 if the budget is already past its limit.
    pub(super) fn count_in(&self, budget: &Arc<MemoryBudget>) -> Result<()> {
        self.counter.count_in(budget, SENDS_RESERVATION)
    }

    /// The bytes waiting, each frame once.
    #[cfg(test)]
    pub(super) fn bytes(&self) -> usize {
        self.counter.bytes()
    }

    /// \[DESIGN\] The bytes of frames that may not be replaced that each of
    /// `links` queues holds (`SENDS_PART`).
    pub(super) fn bound(&self, links: usize) -> usize {
        let share = self.counter.limit().checked_div(SENDS_PART).unwrap_or(0);
        share.checked_div(links.max(1)).unwrap_or(share)
    }

    /// `frame` held by one more queue, counted if no other held it.
    fn hold(&self, frame: &Arc<[u8]>) {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        let queues = held.entry(Arc::as_ptr(frame).addr()).or_default();
        *queues = queues.saturating_add(1);
        if *queues == 1 {
            self.counter.add(frame.len());
        }
    }

    /// `frame` held by one queue fewer, no more counted once none holds it.
    fn let_go(&self, frame: &Arc<[u8]>) {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        let at = Arc::as_ptr(frame).addr();
        let Some(queues) = held.get_mut(&at) else { return };
        *queues = queues.saturating_sub(1);
        if *queues == 0 {
            held.remove(&at);
            self.counter.sub(frame.len());
        }
    }
}

/// \[DESIGN\] The least time between two tellings of a link's drops, as
/// checkpoints overdue are told (RULES.md D3303).
pub(super) const TOLD_EVERY: Duration = Duration::from_secs(60);

/// What became of a frame put in a queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Queued {
    /// It waits to be written.
    Waiting,
    /// It was dropped, past the bound. `told` holds the frames the link
    /// dropped since it last told, this one among them, when they are to
    /// be told now, none within `TOLD_EVERY` of the last telling.
    Dropped {
        /// The drops to tell now, if any.
        told: Option<u64>,
    },
}

/// \[DESIGN\] The frames waiting for the link to one member (RULES.md
/// D3303).
pub(super) struct Queue {
    waiting: Mutex<Waiting>,
    ready: Notify,
    sends: Arc<Sends>,
}

/// A queue's frames, and the bytes and count of those that may not be
/// replaced.
#[derive(Default)]
struct Waiting {
    frames: VecDeque<Arc<[u8]>>,
    kept: usize,
    kept_frames: usize,
    /// The frames dropped since the drops were last told.
    dropped: u64,
    /// When the drops were last told.
    told: Option<Instant>,
}

impl Waiting {
    /// Counts a frame dropped at `now`, and gives the drops to tell if
    /// none were told within `TOLD_EVERY`.
    fn dropped_at(&mut self, now: Instant) -> Option<u64> {
        self.dropped = self.dropped.saturating_add(1);
        if self.told.is_some_and(|at| now.saturating_duration_since(at) < TOLD_EVERY) {
            return None;
        }
        self.told = Some(now);
        Some(std::mem::take(&mut self.dropped))
    }
}

impl Queue {
    /// An empty queue, its frames counted in `sends`.
    pub(super) fn new(sends: Arc<Sends>) -> Arc<Queue> {
        Arc::new(Queue { waiting: Mutex::default(), ready: Notify::new(), sends })
    }

    /// Puts `frame` at the end, the older of its tag removed if a newer one
    /// makes them useless, or drops it if it may not be replaced and would
    /// take what such frames hold past `bound` bytes or `QUEUE` frames.
    pub(super) fn push(&self, frame: Arc<[u8]>, bound: usize) -> Queued {
        self.push_at(frame, bound, Instant::now())
    }

    /// Puts `frame` as `push` does, the drops told as of `now`.
    pub(super) fn push_at(&self, frame: Arc<[u8]>, bound: usize, now: Instant) -> Queued {
        let mut waiting = self.locked();
        if let Some(tag) = replaceable(&frame) {
            let (older, kept): (VecDeque<_>, VecDeque<_>) = waiting.frames.drain(..).partition(|f| f.first() == Some(&tag));
            waiting.frames = kept;
            for f in &older {
                self.sends.let_go(f);
            }
        } else {
            let after = waiting.kept.saturating_add(frame.len());
            let over = after > bound || waiting.kept_frames >= QUEUE;
            if waiting.kept_frames > 0 && over {
                return Queued::Dropped { told: waiting.dropped_at(now) };
            }
            waiting.kept = after;
            waiting.kept_frames = waiting.kept_frames.saturating_add(1);
        }
        self.sends.hold(&frame);
        waiting.frames.push_back(frame);
        drop(waiting);
        self.ready.notify_one();
        Queued::Waiting
    }

    /// The first frame waiting, taken.
    fn pop(&self) -> Option<Arc<[u8]>> {
        let mut waiting = self.locked();
        let frame = waiting.frames.pop_front()?;
        if replaceable(&frame).is_none() {
            waiting.kept = waiting.kept.saturating_sub(frame.len());
            waiting.kept_frames = waiting.kept_frames.saturating_sub(1);
        }
        self.sends.let_go(&frame);
        Some(frame)
    }

    /// The first frame waiting, taken, waiting for one up to `tick`, and
    /// none if none came within it.
    pub(super) async fn next(&self, tick: Duration) -> Option<Arc<[u8]>> {
        let next = async {
            loop {
                if let Some(frame) = self.pop() {
                    return frame;
                }
                // A frame put after the look and before the wait leaves the
                // notice stored, so the wait ends at once.
                self.ready.notified().await;
            }
        };
        tokio::time::timeout(tick, next).await.ok()
    }

    /// Its frames, locked. Each change leaves them whole.
    fn locked(&self) -> std::sync::MutexGuard<'_, Waiting> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Drop for Queue {
    /// A queue let go, as its member left, no more holds its frames.
    fn drop(&mut self) {
        let frames = std::mem::take(&mut self.locked().frames);
        for f in &frames {
            self.sends.let_go(f);
        }
    }
}

#[cfg(test)]
mod tests;
