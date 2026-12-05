//! \[DESIGN\] A pool's size changed while it runs, as STORAGE.POOL_BYTES
//! changes (RULES.md D2521).
//!
//! A pool grows in place. Its frames are a list that grows without moving
//! a frame (`grown.rs`), its share of the budget is reserved first, so a
//! growth the budget refuses leaves the pool as it was, and the frames made
//! are empty, for the next pages read. Its eviction policy and its hints are
//! told of the frames it has.
//!
//! A pool shrinks by a bound. The frames at the new count of frames and
//! past it are filled no more. Each is let go, its page unmapped and its
//! buffer freed, once nothing holds it. A frame pinned, latched, dirty or
//! owed to a checkpoint's capture is never taken from what holds it, so no
//! statement loses a page it holds. It is let go later, as a claim finds
//! it proposed for eviction, or after a flush has written it back, which
//! every checkpoint does. Its share of the budget is given back at once.
//! A claim that finds every frame below the bound held takes a frame let
//! go back for the while, rather than refuse a page a statement needs. It
//! is let go again as the next claim proposes it. So a shrink never makes
//! a statement fail that the pool before it would have served.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use super::super::{BufferPool, Frame};
use crate::error::{Code, Result, SqlError};
use crate::sync::lock_builtin;

/// What a pool's size moves with, and its frames let go.
#[derive(Default)]
pub(in crate::disk::buffer) struct Sized {
    /// The bytes of the page each frame holds, of a pool made in a budget,
    /// and 0 of one made of a count of frames, whose size never changes.
    page_size: usize,
    /// Frames past the bound, empty, their buffers freed.
    retired: Mutex<Vec<usize>>,
    /// Whether frames past the bound may still hold pages.
    retiring: AtomicBool,
    /// Held while the size changes, so two changes take turns.
    changing: Mutex<()>,
}

impl Sized {
    /// What a pool of pages of `page_size` bytes keeps.
    pub(in crate::disk::buffer) fn of(page_size: usize) -> Sized {
        Sized { page_size, ..Sized::default() }
    }

    /// The bytes of the page each frame holds, 0 for a pool made of a
    /// count of frames.
    pub(in crate::disk::buffer) fn page_size(&self) -> usize {
        self.page_size
    }
}

impl BufferPool {
    /// \[DESIGN\] Makes the pool hold `bytes` of pages, at least one, as
    /// STORAGE.POOL_BYTES changes (RULES.md D2521). It grows at once, and
    /// shrinks as the module says.
    ///
    /// # Errors
    ///
    /// SQLCODE -918 if the budget cannot grant a growth, which leaves the
    /// pool as it was; -910 if the pool was made of a count of frames, not
    /// in a budget.
    pub fn resize(&self, bytes: usize) -> Result<()> {
        let page = self.sized.page_size;
        let Some(frames) = bytes.checked_div(page).map(|f| f.max(1)) else {
            return Err(SqlError::new(Code::Api, "[DESIGN] RULES.md D2521: a pool made of a count of frames keeps its size"));
        };
        let _turn = lock_builtin(&self.sized.changing);
        let now = self.frames();
        if frames > now {
            self.grow(frames, page)
        } else {
            if frames < now {
                self.shrink(frames, page);
            }
            Ok(())
        }
    }

    /// Grows the pool to `frames` frames of pages of `page` bytes.
    fn grow(&self, frames: usize, page: usize) -> Result<()> {
        if let Some(held) = lock_builtin(&self.reservation).as_mut() {
            held.resize(frames.saturating_mul(page))?;
        }
        let before = self.frames.len();
        let made = self.frames.grow_to(frames, Frame::empty);
        let frames = frames.min(made);
        self.eviction.resized(made);
        self.hints.grow(frames);
        // The frames let go below the new bound, and those made, are empty
        // for the next pages. Those made past it are let go already.
        let back: Vec<usize> = {
            let mut retired = lock_builtin(&self.sized.retired);
            let back = retired.iter().copied().filter(|&i| i < frames).collect();
            retired.retain(|&i| i >= frames);
            retired.extend(frames.max(before)..made);
            back
        };
        lock_builtin(&self.empty).extend(back.into_iter().chain(before..frames).rev());
        self.usable.store(frames, Ordering::Release);
        Ok(())
    }

    /// Shrinks the pool to `frames` frames of pages of `page` bytes.
    fn shrink(&self, frames: usize, page: usize) {
        self.usable.store(frames, Ordering::Release);
        if let Some(held) = lock_builtin(&self.reservation).as_mut() {
            held.resize_anyway(frames.saturating_mul(page));
        }
        self.sized.retiring.store(true, Ordering::Release);
        self.retire_over();
    }

    /// \[DESIGN\] Whether frames past its bound may still hold pages, so
    /// what they hold is freed only as they are let go (RULES.md D2962).
    pub(crate) fn settling(&self) -> bool {
        self.sized.retiring.load(Ordering::Acquire)
    }

    /// Lets go each frame past the bound that nothing holds, once a shrink
    /// left some holding pages. A change of size under way is left to.
    pub(in crate::disk::buffer) fn retire_over(&self) {
        if !self.sized.retiring.load(Ordering::Acquire) {
            return;
        }
        let mut left = false;
        for index in self.frames()..self.frames.len() {
            left |= !self.retire(index).unwrap_or(false);
        }
        if !left {
            self.sized.retiring.store(false, Ordering::Release);
        }
    }

    /// Lets frame `index` go if it is past the bound and nothing holds it,
    /// and says whether it holds no page now. A frame holding none is let
    /// go by what empties it (`pop_empty`).
    pub(super) fn retire(&self, index: usize) -> Result<bool> {
        let frame = self.frame(index)?;
        let Some(old) = frame.key() else { return Ok(true) };
        let mut map = self.map(old)?;
        let held = frame.key() != Some(old) || frame.pins.load(Ordering::Acquire) > 0 || index < self.frames();
        if held {
            return Ok(false);
        }
        let Ok(mut latch) = frame.taken() else { return Ok(false) };
        // A page dirty or owed is written back or captured first, by a
        // flush or a claim, never here.
        if frame.dirty.load(Ordering::Acquire) || frame.owed.load(Ordering::Acquire) {
            return Ok(false);
        }
        map.remove(&old);
        frame.set_key(None);
        *latch = Vec::new();
        drop(latch);
        drop(map);
        lock_builtin(&self.sized.retired).push(index);
        Ok(true)
    }

    /// The last empty frame below the bound, those past it let go as they
    /// are found, with their buffers.
    pub(super) fn pop_empty(&self) -> Option<usize> {
        let usable = self.frames();
        let mut over = Vec::new();
        let found = {
            let mut empty = lock_builtin(&self.empty);
            loop {
                let Some(index) = empty.pop() else { break None };
                if index < usable {
                    break Some(index);
                }
                over.push(index);
            }
        };
        for index in over {
            if let Some(frame) = self.frames.get(index) {
                *frame.content.write().unwrap_or_else(PoisonError::into_inner) = Vec::new();
            }
            lock_builtin(&self.sized.retired).push(index);
        }
        found
    }

    /// A frame let go, taken back for a claim that found every frame below
    /// the bound held (`claim.rs`).
    pub(super) fn pop_retired(&self) -> Option<usize> {
        lock_builtin(&self.sized.retired).pop()
    }
}

#[cfg(test)]
mod tests;
