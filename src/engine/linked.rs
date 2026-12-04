//! \[DESIGN\] (RULES.md D1584) What the graph indexes share of logging
//! their changes as deltas: the queue a change's deltas are pushed onto as
//! it is made, under the lock of what it changed, the sink that takes them
//! once drained, and the reading of a delta's bytes. Each delta states what
//! its part of the index now holds, so a copy applying it twice, or over
//! pages written while it was made, holds what it would once.

use std::sync::atomic::AtomicU8;
use std::sync::atomic::Ordering::{Acquire, Release};
use std::sync::{Mutex, MutexGuard};

use crate::error::{Code, Result, SqlError};
use crate::sync::lock_builtin;

/// \[DESIGN\] (RULES.md D1584) Where an index's deltas go once made, as
/// its log record for the members of a group.
pub trait LinkSink: Send + Sync {
    /// Takes `deltas`, each its length as a varint and then its bytes,
    /// numbered from `first` in order.
    ///
    /// # Errors
    ///
    /// The log's. The deltas are made, so the database stops taking
    /// changes.
    fn take(&self, first: u64, deltas: &[u8]) -> Result<()>;
}

/// What a copy made of a run of another copy's deltas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Applied {
    /// It applied the run, passed over it, or waits for a run of the whole
    /// index.
    Taken,
    /// It lost the stream: the run changed a part of the index from what
    /// the copy never held. It waits for a run of the whole index.
    Lost,
}

/// \[DESIGN\] (RULES.md D1584) How far a copy applied the last run of its
/// index's whole structure. A run begins by emptying the copy and ends
/// with a delta of its own, so a run a crash cut short, its first records
/// durable and its last not, is told from one applied whole.
#[derive(Default)]
pub struct WholeRun(AtomicU8);

/// A run of the whole begun, and one ended. Zero is none applied.
const BEGUN: u8 = 1;
const ENDED: u8 = 2;

impl WholeRun {
    /// Notes that a run of the whole began.
    pub fn begun(&self) {
        self.0.store(BEGUN, Release);
    }
    /// Notes that the run ended.
    pub fn ended(&self) {
        self.0.store(ENDED, Release);
    }
    /// None if it applied no run of the whole, else whether the last one
    /// it began ended.
    pub fn state(&self) -> Option<bool> {
        match self.0.load(Acquire) {
            BEGUN => Some(false),
            ENDED => Some(true),
            _ => None,
        }
    }
}

/// \[DESIGN\] (RULES.md D1584) What a copy at sequence `seq` makes of a
/// run from `first`, its last run of the whole as `run` says
/// (`WholeRun::state`). None if the run goes on from its sequence, to be
/// applied. Past a gap it has lost the stream if its last run of the whole
/// was cut, as after a crash the log it follows now, another primary's or
/// another timeline's, holds none of that run's rest. So it is built again
/// of its rows and waits for a run of the whole.
///
/// # Errors
///
/// SQLCODE -916 for any other gap.
pub fn past_gap(first: u64, seq: u64, run: Option<bool>) -> Result<Option<Applied>> {
    if first <= seq.saturating_add(1) {
        return Ok(None);
    }
    if run == Some(false) { Ok(Some(Applied::Lost)) } else { Err(corrupt("a graph's deltas skip some of its sequence")) }
}

/// An index's deltas made and not yet drained, their count and bytes.
#[derive(Default)]
pub struct Pending {
    queue: Mutex<(u64, Vec<u8>)>,
}

impl Pending {
    /// Pushes `delta` after those pushed before.
    pub fn push(&self, delta: &[u8]) {
        Held(lock_builtin(&self.queue)).push(delta);
    }

    /// The queue, held, so a change made while it is held is pushed before
    /// any delta another writer makes once it sees the change. A node is
    /// appended so, as a list naming it may be pushed as soon as it is.
    pub fn hold(&self) -> Held<'_> {
        Held(lock_builtin(&self.queue))
    }

    /// The deltas pushed, taken, and their count.
    pub fn take(&self) -> (u64, Vec<u8>) {
        std::mem::take(&mut *lock_builtin(&self.queue))
    }

    /// Puts back the deltas `taken`, their count and run, taken and not
    /// logged, ahead of those pushed since, so they are logged next in
    /// their order.
    pub fn put_back(&self, taken: (u64, Vec<u8>)) {
        Held(lock_builtin(&self.queue)).put_back(taken);
    }
}

/// An index's queue of deltas, held.
pub struct Held<'a>(MutexGuard<'a, (u64, Vec<u8>)>);

impl Held<'_> {
    /// Pushes `delta` after those pushed before.
    pub fn push(&mut self, delta: &[u8]) {
        let queue = &mut *self.0;
        queue.0 = queue.0.saturating_add(1);
        put_varint(&mut queue.1, u64::try_from(delta.len()).unwrap_or(u64::MAX));
        queue.1.extend_from_slice(delta);
    }

    /// The deltas pushed, taken, and their count.
    pub fn take(&mut self) -> (u64, Vec<u8>) {
        std::mem::take(&mut *self.0)
    }

    /// As `Pending::put_back`.
    pub fn put_back(&mut self, (n, mut run): (u64, Vec<u8>)) {
        let queue = &mut *self.0;
        run.extend_from_slice(&queue.1);
        *queue = (n.saturating_add(queue.0), run);
    }

    /// Drops the deltas pushed and not yet drained, as a run of the whole
    /// index takes their place.
    pub fn clear(&mut self) {
        *self.0 = (0, Vec::new());
    }
}

/// The zigzag step from `before` to `n`.
pub fn step(before: u32, n: u32) -> u64 {
    match n.checked_sub(before) {
        Some(up) => u64::from(up).saturating_mul(2),
        None => u64::from(before.saturating_sub(n)).saturating_mul(2).saturating_sub(1),
    }
}

/// The id `code` steps to from `before`.
pub fn stepped(before: u32, code: u64) -> Option<u32> {
    let size = u32::try_from(code.div_ceil(2)).ok()?;
    if code.is_multiple_of(2) { before.checked_add(size) } else { before.checked_sub(size) }
}

/// The bytes of a delta, read in turn.
pub struct Bytes<'a> {
    rest: &'a [u8],
}

impl<'a> Bytes<'a> {
    /// The bytes of `rest`, from their start.
    pub fn new(rest: &'a [u8]) -> Bytes<'a> {
        Bytes { rest }
    }

    /// The bytes not yet read.
    pub fn rest(&self) -> &'a [u8] {
        self.rest
    }

    /// Whether every byte is read.
    pub fn is_empty(&self) -> bool {
        self.rest.is_empty()
    }

    /// The next `n` bytes.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 past the end.
    pub fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (now, rest) = self.rest.split_at_checked(n).ok_or_else(|| corrupt("a graph delta is cut short"))?;
        self.rest = rest;
        Ok(now)
    }

    /// The next byte.
    ///
    /// # Errors
    ///
    /// As `take`.
    pub fn u8(&mut self) -> Result<u8> {
        self.take(1)?.first().copied().ok_or_else(|| corrupt("a graph delta is cut short"))
    }

    /// The next LEB128 varint.
    ///
    /// # Errors
    ///
    /// As `take`, and SQLCODE -916 past 64 bits.
    pub fn varint(&mut self) -> Result<u64> {
        let mut value = 0_u64;
        for shift in (0..u64::BITS).step_by(VARINT_BITS) {
            let byte = self.u8()?;
            value |= u64::from(byte & VARINT_MASK).checked_shl(shift).unwrap_or(0);
            if byte & VARINT_MORE == 0 {
                return Ok(value);
            }
        }
        Err(corrupt("a varint is longer than 64 bits"))
    }

    /// The next varint, as a node id.
    ///
    /// # Errors
    ///
    /// As `varint`, and SQLCODE -916 for no id.
    pub fn id(&mut self) -> Result<u32> {
        u32::try_from(self.varint()?).ok().filter(|id| *id < u32::MAX).ok_or_else(|| corrupt("a graph delta names no node"))
    }

    /// The next delta of a run, as its length and bytes.
    ///
    /// # Errors
    ///
    /// As `take`.
    pub fn delta(&mut self) -> Result<&'a [u8]> {
        let len = usize::try_from(self.varint()?).map_err(|_| corrupt("a graph delta is too long"))?;
        self.take(len)
    }
}

/// The bits of a varint byte holding the value (LEB128).
pub(crate) const VARINT_BITS: usize = 7;
/// The value's bits of a varint byte.
pub(crate) const VARINT_MASK: u8 = 0x7F;
/// The bit of a varint byte saying another follows.
pub(crate) const VARINT_MORE: u8 = 0x80;

/// Appends `value` as a LEB128 varint.
pub fn put_varint(out: &mut Vec<u8>, mut value: u64) {
    while value > u64::from(VARINT_MASK) {
        out.push(u8::try_from(value & u64::from(VARINT_MASK)).unwrap_or(0) | VARINT_MORE);
        value >>= VARINT_BITS;
    }
    out.push(u8::try_from(value).unwrap_or(0));
}

/// SQLCODE -916 for a malformed delta.
#[cold]
#[inline(never)]
pub fn corrupt(why: &str) -> SqlError {
    SqlError::new(Code::Corrupt, format!("[DESIGN] an index's logged change is malformed: {why}"))
}
