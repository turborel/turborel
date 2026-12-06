//! \[EXTENSION\] The inbox, where a transport puts the frames arrived for a
//! replica until its driver takes them (RULES.md D57, D3305).
//!
//! It is bounded in bytes by what its transport's links hold, the links'
//! bytes for each other member (`Inbox::bound_to`, RULES.md D3921), and
//! counted in its database's memory budget as `INBOX_RESERVATION` once its
//! driver knows the budget (`Inbox::count_in`). Under the bound every frame is kept. A frame that
//! arrives past it removes the older frames of its tag from the same
//! member, if its tag is one a newer frame makes useless (`REPLACEABLE`,
//! RULES.md D3303), and is put at the end. Any other frame, as a PREPARE,
//! is kept all the same, past the bound. Its driver drains the inbox at
//! each turn, so what it holds past the bound lasts a turn, and a PREPARE
//! dropped would cost only its resending at the next heartbeat. So no
//! frame is dropped unseen. Those replaced are made useless by the newer.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use turborel::error::Result;
use turborel::memory::{MemoryBudget, Reservation};

use crate::ReplicaId;
use crate::capabilities::replaceable;

/// \[DESIGN\] What the inbox's bytes are counted as in its database's
/// memory budget (RULES.md D3305).
pub const INBOX_RESERVATION: &str = "replication inbox";

/// \[EXTENSION\] Frames arrived for a replica, and not yet taken by its
/// driver. A transport puts them here, in the order they arrived, each
/// with when it arrived, so the driver steps them among the ticks of the
/// time it did not run (RULES.md D1423). It is bounded and counted as the
/// module's documentation tells.
#[derive(Default)]
pub struct Inbox {
    frames: Mutex<Arrivals>,
    arrived: Condvar,
}

/// A frame arrived, as whom it came from, its bytes, and when.
pub type Arrived = (ReplicaId, Vec<u8>, Instant);

/// The frames waiting, their bytes, and where they are counted.
#[derive(Default)]
struct Arrivals {
    frames: VecDeque<Arrived>,
    bytes: usize,
    counted: Option<Counted>,
    /// The bytes past which a frame arrived replaces, none before its
    /// transport bounds it.
    most: Option<usize>,
}

/// The budget an inbox is counted in, and its reservation there.
struct Counted {
    budget: Arc<MemoryBudget>,
    reservation: Reservation,
}

impl Arrivals {
    /// The bytes held past which a frame arrived replaces the older of its
    /// tag (`Inbox::bound_to`), and none before it is bounded.
    fn bound(&self) -> usize {
        self.most.unwrap_or(usize::MAX)
    }

    /// Removes the frames from `from` of `frame`'s tag, if it is one a newer
    /// frame makes useless (RULES.md D3303).
    fn replace(&mut self, from: ReplicaId, frame: &[u8]) {
        let Some(tag) = replaceable(frame) else { return };
        let mut removed = 0_usize;
        self.frames.retain(|(sender, older, _)| {
            let useless = *sender == from && older.first() == Some(&tag);
            if useless {
                removed = removed.saturating_add(older.len());
            }
            !useless
        });
        self.bytes = self.bytes.saturating_sub(removed);
    }

    /// Notes the bytes held in the budget, if counted. It takes no lock of
    /// the budget's (`Reservation::resize_anyway`).
    fn count(&mut self) {
        let bytes = self.bytes;
        if let Some(counted) = self.counted.as_mut() {
            counted.reservation.resize_anyway(bytes);
        }
    }

    /// Every frame waiting, taken, none held then.
    fn drain(&mut self) -> VecDeque<Arrived> {
        self.bytes = 0;
        self.count();
        std::mem::take(&mut self.frames)
    }
}

impl Inbox {
    /// `frame` arrived from `from`, now.
    pub fn push(&self, from: ReplicaId, frame: Vec<u8>) {
        self.push_at(from, frame, Instant::now());
    }

    /// `frame` arrived from `from` at `at`. Past the bound, it replaces the
    /// older of its tag from `from`, if a newer one makes them useless.
    pub fn push_at(&self, from: ReplicaId, frame: Vec<u8>, at: Instant) {
        let mut arrivals = self.locked();
        if arrivals.bytes.saturating_add(frame.len()) > arrivals.bound() {
            arrivals.replace(from, &frame);
        }
        arrivals.bytes = arrivals.bytes.saturating_add(frame.len());
        arrivals.frames.push_back((from, frame, at));
        arrivals.count();
        drop(arrivals);
        self.arrived.notify_all();
    }

    /// \[DESIGN\] Bounds it to `bytes`, past which a frame arrived replaces
    /// the older of its kind (RULES.md D3305, D3921). Its transport gives
    /// what its links to the other members hold together, as what arrives
    /// between two turns is what they sent.
    pub fn bound_to(&self, bytes: usize) {
        self.locked().most = Some(bytes);
    }

    /// \[DESIGN\] Counts the bytes it holds in `budget`, as
    /// `INBOX_RESERVATION`, from now on (RULES.md D3305). Its driver calls it once it knows its database's
    /// budget.
    ///
    /// # Errors
    ///
    /// SQLCODE -918 if the budget is already past its limit.
    pub fn count_in(&self, budget: Arc<MemoryBudget>) -> Result<()> {
        let reservation = budget.reserve(0, INBOX_RESERVATION)?;
        let mut arrivals = self.locked();
        arrivals.counted = Some(Counted { budget, reservation });
        arrivals.count();
        Ok(())
    }

    /// The bytes of the frames waiting.
    pub fn bytes(&self) -> usize {
        self.locked().bytes
    }

    /// The frames arrived, oldest first, taken.
    pub fn take(&self) -> Vec<(ReplicaId, Vec<u8>)> {
        self.locked().drain().into_iter().map(|(from, frame, _)| (from, frame)).collect()
    }

    /// The frames arrived, oldest first, each with when it arrived, taken.
    pub fn take_arrived(&self) -> Vec<Arrived> {
        self.locked().drain().into_iter().collect()
    }

    /// Lets go of every frame waiting, as its replica stopped.
    pub fn clear(&self) {
        drop(self.locked().drain());
    }

    /// Waits until a frame waits, or `most` passes.
    pub fn wait(&self, most: Duration) {
        let frames = self.locked();
        if frames.frames.is_empty() {
            drop(self.arrived.wait_timeout(frames, most).unwrap_or_else(PoisonError::into_inner));
        }
    }

    /// The frames, locked. Each change leaves them whole.
    fn locked(&self) -> std::sync::MutexGuard<'_, Arrivals> {
        self.frames.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests;
