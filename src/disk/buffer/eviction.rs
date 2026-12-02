//! \[DESIGN\] Eviction policies for the buffer pool (RULES.md D30). A policy
//! chooses which frame gives up its page when a page not in the pool is
//! wanted. The policy is an extension point. CLOCK is built in, and a
//! policy pushed from outside is read by `policy.rs`'s evictor.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use super::Key;
use super::grown::Grown;

/// \[DESIGN\] An eviction policy, an extension point (RULES.md D30).
///
/// Its contract follows (RULES.md R-SAFE-3). Its unit tests and
/// `test/integration/buffer.rs` check it for `Clock`.
/// * It is made for a pool of a given number of frames, and only ever
///   proposes one of them, or of those `resized` told it of since. A
///   policy that keeps nothing by frame may ignore `resized`. One that is
///   not resized proposes no frame a pool grew by, which is then filled
///   once and kept (RULES.md D2521).
/// * `victim` proposes only frames `evictable` accepts, and `None` when it
///   finds none it would evict now (CLOCK spares frames used again while
///   it sweeps). Its proposal may be stale by the time the pool acts on
///   it, so the pool checks again and asks again. After a `None` while
///   some frame is evictable, the pool asks again for a bounded while
///   (`pool/claim.rs`).
/// * Methods may be called from several threads at once and take `&self`,
///   so the policy guards its own state. The pool calls them holding no
///   lock, and they never call back into the pool (RULES.md R-ERR-4).
/// * `accessed` may be told of a frame not used. That is a frame a read
///   hinted, told before the frame is latched and found to hold another
///   page.
pub trait Eviction: Send + Sync {
    /// Its name, for messages.
    fn name(&self) -> &'static str;
    /// Frame `frame` was used, its page read or written.
    fn accessed(&self, frame: usize);
    /// A frame to evict, among those `evictable` accepts.
    fn victim(&self, evictable: &dyn Fn(usize) -> bool) -> Option<usize>;
    /// Frame `frame` was given the page `key` as it was read in, with no
    /// lock held. A policy weighing pages by their file needs this (RULES.md
    /// D283). By default it does nothing.
    fn placed(&self, _frame: usize, _key: Key) {}
    /// The pool now has `frames` frames, more than before, as it grew in
    /// place (`pool/resize.rs`, RULES.md D2521). It is told with no lock
    /// held. By default it does nothing.
    fn resized(&self, _frames: usize) {}
}

/// \[DESIGN\] CLOCK (Corbató, 1968), an approximation of least recently
/// used. Each frame has a reference bit, set when it is used. A hand sweeps
/// the frames, clears set bits, and evicts the first frame whose bit is
/// already clear. It is lock-free, as a bit and the hand are atomics.
pub struct Clock {
    /// A bit for each frame, grown as the pool grows (`grown.rs`).
    referenced: Grown<AtomicBool>,
    /// The frames it sweeps.
    frames: AtomicUsize,
    hand: AtomicUsize,
}

impl Clock {
    /// The policy for a pool of `frames` frames.
    pub fn new(frames: usize) -> Clock {
        Clock { referenced: Grown::new(frames, |_| AtomicBool::new(false)), frames: AtomicUsize::new(frames), hand: AtomicUsize::new(0) }
    }
}

impl Eviction for Clock {
    fn name(&self) -> &'static str {
        "clock"
    }
    fn accessed(&self, frame: usize) {
        // Written only when clear, so a frame used on many cores does not
        // move its cache line between them on every use.
        if let Some(bit) = self.referenced.get(frame).filter(|bit| !bit.load(Ordering::Relaxed)) {
            bit.store(true, Ordering::Relaxed);
        }
    }
    fn victim(&self, evictable: &dyn Fn(usize) -> bool) -> Option<usize> {
        let frames = self.frames.load(Ordering::Acquire);
        // Two sweeps, as the first may only clear bits.
        for _ in 0..frames.saturating_mul(2) {
            let frame = self.hand.fetch_add(1, Ordering::Relaxed).checked_rem(frames)?;
            let Some(bit) = self.referenced.get(frame) else { continue };
            if evictable(frame) && !bit.swap(false, Ordering::Relaxed) {
                return Some(frame);
            }
        }
        None
    }
    fn resized(&self, frames: usize) {
        let made = self.referenced.grow_to(frames, |_| AtomicBool::new(false));
        self.frames.fetch_max(made.min(frames), Ordering::AcqRel);
    }
}

// Unit tests of CLOCK's choices (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D30, CLOCK. A frame used since the hand
    /// last passed is spared once. Frames `evictable` refuses are never
    /// proposed. With none evictable, or no frames, there is no victim.
    ///
    /// MC/DC of the choice (evictable and not referenced) takes three
    /// cases. Evictable and referenced is spared, not evictable and not
    /// referenced is skipped, and evictable and not referenced is chosen.
    #[test]
    fn clock_spares_used_frames_once_and_skips_refused_ones() {
        let clock = Clock::new(3);
        clock.accessed(0);
        clock.accessed(7);
        assert_eq!(clock.victim(&|_| true), Some(1), "0 was used: spared, its bit cleared");
        assert_eq!(clock.victim(&|f| f != 2), Some(0), "2 refused; 0's bit was cleared");
        assert_eq!(clock.victim(&|_| false), None);
        assert_eq!(Clock::new(0).victim(&|_| true), None);
        assert_eq!(clock.name(), "clock");
    }

    /// Verifies: [DESIGN] RULES.md D2521. A clock told its pool grew
    /// sweeps the frames grown by too, and one told of fewer keeps them.
    #[test]
    fn clock_sweeps_the_frames_a_pool_grew_by() {
        let clock = Clock::new(2);
        clock.resized(5);
        assert_eq!(clock.victim(&|f| f == 4), Some(4), "a frame grown by is proposed");
        clock.resized(3);
        assert_eq!(clock.victim(&|f| f == 4), Some(4), "kept as it was told");
    }
}
