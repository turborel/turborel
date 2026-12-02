//! \[DESIGN\] Claiming a frame for a page not in the pool (RULES.md D30,
//! D38). The frame is an empty one, or one the eviction policy proposes.
//! A proposed frame is checked again under the shards of both pages to be
//! still unpinned. It is latched exclusively without waiting and seen
//! unpinned once more under that latch, because a hold that finds the
//! frame by its hint pins it under the latch alone (`hits.rs`, RULES.md
//! D854).
//!
//! A frame proposed may be held. It may be pinned, or latched by a read
//! that hit by its hint (`hits.rs`), which takes the latch and no pin. A
//! pinned frame is held for as long as its holder likes. A latched one is
//! held only for as long as one read of the page takes, so it is busy for
//! a moment. So is an unpinned frame the eviction policy declines to
//! propose. CLOCK spares a frame used since its hand last passed. Frames
//! read over and over, or a hand moved on by other claims meanwhile, can
//! see it sweep the pool twice and propose none.
//!
//! A claim tries each frame once. If none could be taken and some were only
//! busy, it sleeps a while and tries again. It is refused (SQLCODE -918)
//! when all are pinned, or when the busy ones stay busy past its wait,
//! because the latch may be the claiming thread's own. The wait is bounded
//! two ways. One bound counts rounds in which the pool did nothing else,
//! with no read hitting, missing or evicting. A thread starved of the CPU
//! while it holds a latch then does not get a claim refused while other
//! reads go on. The other bound is a longer while in all, so a latch the
//! claiming thread holds is refused in the end however busy the pool. An
//! undo (`Undoing`) is not refused then but waits for a frame, for a
//! bounded while too (`all_held`). A pool shrunk lends a claim a frame it
//! let go before either (`resize.rs`, RULES.md D2521).

use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use super::{Claim, Latch};
use crate::disk::buffer::Pin;
use crate::disk::buffer::hits::Kept;
use crate::disk::buffer::{BufferPool, Key, UNDO_WAITS, all_held, count};
use crate::error::Result;
use crate::hash::xxhash::{Xxh3Map, Xxh3Set};
use crate::sync::lock_builtin;

/// \[DESIGN\] The first sleep of a thread waiting for frames latched by
/// reads that hit by their hint. Each round sleeps twice the last, up to
/// `LATCH_WAIT_MOST`. It is short, as such a latch is held for one read.
const LATCH_WAIT_FIRST: Duration = Duration::from_micros(10);
/// \[DESIGN\] The longest sleep of a round.
const LATCH_WAIT_MOST: Duration = Duration::from_millis(1);
/// \[DESIGN\] Rounds a claim waits for busy frames while the pool does
/// nothing else before it is refused. The sleeps of this many rounds add up
/// to some 20 ms, far more than a read of a page takes.
const CLAIM_ROUNDS: u32 = 26;
/// \[DESIGN\] The longest a claim waits for busy frames, however busy
/// the pool is meanwhile.
const CLAIM_MOST: Duration = Duration::from_millis(500);
/// \[DESIGN\] Rounds `free_when_released` waits for a page latched by a
/// read that hit by its hint, some 200 ms in all. That is longer than a
/// claim's wait, as giving up fails the change that frees the page.
pub(super) const FREE_ROUNDS: u32 = 200;
/// \[DESIGN\] Rounds `free_when_released` waits for a page pinned, some
/// 1 s in all, as a reader holding its pin may wait for a frame for
/// another page meanwhile (up to `CLAIM_MOST`). The wait is bounded because
/// the pin may be the caller's own, a programming error that would
/// otherwise wait for ever.
pub(super) const FREE_PIN_ROUNDS: u32 = 1000;

/// Sleeps round `round` of waiting for frames held, if fewer than
/// `rounds` were slept, and counts it. It says whether it slept.
pub(super) fn latch_wait(round: &mut u32, rounds: u32) -> bool {
    if *round >= rounds {
        return false;
    }
    let factor = 1_u32.checked_shl(*round).unwrap_or(u32::MAX);
    thread::sleep(LATCH_WAIT_FIRST.saturating_mul(factor).min(LATCH_WAIT_MOST));
    *round = round.saturating_add(1);
    true
}

/// A claim's wait for frames busy for a moment. It keeps its rounds slept,
/// the rounds in which the pool did nothing else, the pool's work last
/// seen (`BufferPool::work`), and when it began.
#[derive(Default)]
struct Busy {
    round: u32,
    stalled: u32,
    seen: Option<u64>,
    since: Option<Instant>,
}

impl Busy {
    /// Sleeps a round, the pool having done `work`, unless the wait is
    /// over, and says whether it slept. The wait is over after
    /// `CLAIM_ROUNDS` rounds in which the pool did nothing else, or after
    /// `CLAIM_MOST` in all.
    fn wait(&mut self, work: u64) -> bool {
        let since = *self.since.get_or_insert_with(Instant::now);
        if self.seen.replace(work).is_some_and(|seen| seen != work) {
            self.stalled = 0;
        }
        if self.stalled >= CLAIM_ROUNDS || since.elapsed() >= CLAIM_MOST {
            return false;
        }
        self.stalled = self.stalled.saturating_add(1);
        latch_wait(&mut self.round, u32::MAX)
    }
}

/// The frames a claim found held in this round of proposals, so the
/// eviction policy is not asked for them again, and whether any was only
/// latched. It is a set of those frames alone, empty until a frame is found
/// held. A claim that finds one held costs what it tried, never a mark for
/// each frame of the pool, which may hold millions.
#[derive(Default)]
struct Tried {
    frames: Xxh3Set<usize>,
    latched: bool,
}

impl Tried {
    /// Whether frame `index` was tried.
    fn has(&self, index: usize) -> bool {
        !self.frames.is_empty() && self.frames.contains(&index)
    }

    /// Notes frame `index` tried, and only latched if `latched`.
    fn note(&mut self, index: usize, latched: bool) {
        self.frames.insert(index);
        self.latched |= latched;
    }
}

/// What came of trying to evict a frame proposed.
enum Attempt {
    /// Taken for the page.
    Taken(Claim),
    /// The page was mapped by another thread meanwhile.
    Mapped,
    /// Pinned, given to another page, or emptied.
    Held,
    /// Unpinned, but latched by a read that hit by its hint.
    Latched,
    /// No frame was empty, so one is to be evicted.
    NoneEmpty,
}

impl BufferPool {
    /// Claims a frame for `key`, an empty one or one the eviction policy
    /// proposes. `None` if another thread mapped `key` meanwhile.
    pub(super) fn claim(&self, key: Key) -> Result<Option<Claim>> {
        let (mut tried, mut busy, mut waited) = (Tried::default(), Busy::default(), None);
        loop {
            match self.claim_empty(key)? {
                Attempt::Taken(claim) => return Ok(Some(self.placed(claim, key))),
                Attempt::Mapped => return Ok(None),
                Attempt::NoneEmpty | Attempt::Held | Attempt::Latched => {}
            }
            let evictable = |index: usize| {
                !tried.has(index) && self.frames.get(index).is_some_and(|f| f.pins.load(Ordering::Acquire) == 0 && f.key().is_some())
            };
            // Frames only busy, latched or declined by the policy though
            // unpinned, are waited for a bounded while; frames all held are
            // refused, or waited for by an undo alone (RULES.md D38,
            // `all_held`). Either way all are tried again.
            let Some(index) = self.eviction.victim(&evictable) else {
                let declined = (0..self.frames.len()).any(evictable);
                if (tried.latched || declined) && busy.wait(self.work()) {
                    self.counters.held_waits.fetch_add(1, Ordering::Relaxed);
                } else if let Some(attempt) = self.claim_lent(key)? {
                    return Ok(attempt);
                } else {
                    all_held(self.frames(), &mut waited, UNDO_WAITS)?;
                }
                tried = Tried::default();
                continue;
            };
            // A frame past a shrunk pool's bound is let go, not filled, if
            // nothing holds it. One dirty is evicted as any other, so its
            // page is written back, and let go once proposed again clean
            // (`resize.rs`, RULES.md D2521).
            if index >= self.frames() {
                let retired = self.retire(index)?;
                if retired {
                    continue;
                }
            }
            match self.evict(key, index)? {
                Attempt::Taken(claim) => return Ok(Some(self.placed(claim, key))),
                Attempt::Mapped => return Ok(None),
                Attempt::Held | Attempt::NoneEmpty => tried.note(index, false),
                Attempt::Latched => tried.note(index, true),
            }
        }
    }

    /// `claim`, the eviction policy told the page its frame now holds,
    /// no lock held (`Eviction::placed`).
    fn placed(&self, claim: Claim, key: Key) -> Claim {
        self.eviction.placed(claim.frame, key);
        claim
    }

    /// The work the pool has done, as reads that hit, missed, or evicted. A
    /// claim waiting for busy frames waits on while it grows.
    fn work(&self) -> u64 {
        let get = |c: &AtomicU64| c.load(Ordering::Relaxed);
        self.hints.hits().wrapping_add(get(&self.counters.misses)).wrapping_add(get(&self.counters.evictions))
    }

    /// An empty frame claimed for `key`, under its shard. The result is
    /// `Taken`, `Mapped` if `key` is mapped already, or `NoneEmpty`.
    fn claim_empty(&self, key: Key) -> Result<Attempt> {
        self.claim_from(key, BufferPool::pop_empty)
    }

    /// A frame a shrink let go claimed for `key`, every frame below the
    /// bound held (`resize.rs`, RULES.md D2521). It is `None` if there is
    /// none, and otherwise what `claim` gives.
    fn claim_lent(&self, key: Key) -> Result<Option<Option<Claim>>> {
        match self.claim_from(key, BufferPool::pop_retired)? {
            Attempt::Taken(claim) => Ok(Some(Some(self.placed(claim, key)))),
            Attempt::Mapped => Ok(Some(None)),
            Attempt::NoneEmpty | Attempt::Held | Attempt::Latched => Ok(None),
        }
    }

    /// An empty frame `pop` gives claimed for `key`, under its shard. The
    /// result is `Taken`, `Mapped` if `key` is mapped already, or
    /// `NoneEmpty`.
    fn claim_from(&self, key: Key, pop: fn(&BufferPool) -> Option<usize>) -> Result<Attempt> {
        let mut map = self.map(key)?;
        if map.contains_key(&key) {
            return Ok(Attempt::Mapped);
        }
        let Some(index) = pop(self) else { return Ok(Attempt::NoneEmpty) };
        // An empty frame's latch is held only by a read that found it holds
        // no page, and lets go at once.
        let frame = self.frame(index)?;
        let latch = frame.latched();
        self.take(&mut map, (index, latch), key, None).map(Attempt::Taken)
    }

    /// Tries to take frame `index`, proposed for eviction, for `key`, under
    /// the shards of both pages.
    fn evict(&self, key: Key, index: usize) -> Result<Attempt> {
        let frame = self.frame(index)?;
        let Some(old) = frame.key() else { return Ok(Attempt::Held) };
        let (mut map, mut old_map) = self.maps(key, old)?;
        if map.contains_key(&key) {
            return Ok(Attempt::Mapped);
        }
        // Still the page it held, and unpinned, now that both shards are
        // locked. Pins rise only under the shard of the page held, or under
        // the frame's latch, where they are looked at again
        // (`Frame::taken`).
        if frame.key() != Some(old) || frame.pins.load(Ordering::Acquire) > 0 {
            return Ok(Attempt::Held);
        }
        let latch = match frame.taken() {
            Ok(latch) => latch,
            Err(Kept::Latched) => return Ok(Attempt::Latched),
            Err(Kept::Pinned) => return Ok(Attempt::Held),
        };
        count(&self.counters.evictions);
        let claim = self.take(&mut map, (index, latch), key, Some(old))?;
        // A dirty page stays mapped until written back (`fill`).
        if claim.write_back.is_none() {
            old_map.as_mut().unwrap_or(&mut map).remove(&old);
        }
        Ok(Attempt::Taken(claim))
    }

    /// Maps frame `index`, latched exclusively, to `key` in `map`, its
    /// shard's, pinned and loading; `old` is the page it held, written back
    /// only if dirty.
    fn take(&self, map: &mut Xxh3Map<Key, usize>, (index, latch): (usize, Latch<'_>), key: Key, old: Option<Key>) -> Result<Claim> {
        let frame = self.frame(index)?;
        map.insert(key, index);
        frame.pins.fetch_add(1, Ordering::AcqRel);
        frame.set_key(Some(key));
        frame.loading.store(true, Ordering::Release);
        // Owed, it is captured as a dirty page is written back, counted in
        // flight before the latch is let go (`capture.rs`).
        let owed = old.is_some_and(|_| self.owed_taken(frame));
        drop(latch);
        let dirty = frame.dirty.swap(false, Ordering::AcqRel);
        Ok(Claim { frame: index, write_back: old.filter(|_| dirty || owed), owed, evicted: old.is_some() })
    }
}

impl BufferPool {
    /// Puts frame `index` back holding `old`, dirty, after writing it back
    /// failed. `key`, which claimed it, is unmapped, and `old`, still
    /// mapped, is mapped to it again.
    pub(super) fn restore(&self, index: usize, key: Key, old: Key, content: Vec<u8>) {
        let Some(frame) = self.frames.get(index) else { return };
        if let Ok((mut map, mut old_map)) = self.maps(key, old) {
            map.remove(&key);
            old_map.as_mut().unwrap_or(&mut map).insert(old, index);
            let mut latch = frame.latched();
            frame.set_key(Some(old));
            *latch = content;
        }
        self.made_dirty(frame);
        frame.ready();
        drop(Pin(frame));
    }

    /// Empties frame `index` after reading `key` into it failed.
    pub(super) fn restore_empty(&self, index: usize, key: Key) {
        let Some(frame) = self.frames.get(index) else { return };
        if let Ok(mut map) = self.map(key) {
            map.remove(&key);
            let _latch = frame.latched();
            frame.set_key(None);
            lock_builtin(&self.empty).push(index);
        }
        frame.ready();
        drop(Pin(frame));
    }
}
