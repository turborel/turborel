//! \[EXTENSION\] (RULES.md D1514, D1515) The feeder of one member of a
//! spread part. It opens the member's link, asks it the part, and takes
//! in what the member says until the part is done with it. A morsel the
//! member begins is waited for from then, its rows kept as they come,
//! and given here whole once the member ends it. Rows of a morsel taken
//! back to be read here are dropped. A link lost, a member declining the
//! part, a message malformed or a morsel the member failed has its
//! morsels read here, so a member's failure costs time and never a row
//! (RULES.md D1519). A morsel failed is released to the member as it is
//! heard, so the member's run, which leads only so far past the morsels
//! released, goes on past it (RULES.md D1514).
//!
//! \[EXTENSION\] Each message taken in tells the scan's count the bytes the
//! member sent so far and the time from the feed's start, which
//! STATEMENT_PROGRESS shows of the member (RULES.md D3575). It is told on
//! the feeder's own thread, once a message, which holds a batch of rows,
//! not once a row.

use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};
use std::time::Instant;

use super::{LOOK, OPENED, Shared, Slot};
use crate::parts::Spreader;
use crate::parts::wire::{Message, Open};

/// Feeds the member of place `i` of `shared` the part `open` asks, through
/// `spreader`, until it is done with it or lost. The link is closed as it
/// ends.
pub(super) fn feed(shared: &Arc<Shared>, i: usize, spreader: &dyn Spreader, open: Open) {
    let Some(fed) = shared.fed.get(i) else { return };
    let link = match spreader.open(fed.member) {
        Ok(link) => Arc::from(link),
        Err(_) => return shared.lose(i),
    };
    *fed.link.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&link));
    if shared.ended.load(Ordering::Acquire) {
        drop(fed.link.lock().unwrap_or_else(PoisonError::into_inner).take());
        return;
    }
    if link.send(Message::Open(open).encode()).is_err() {
        return shared.lose(i);
    }
    let (began, mut moved) = (Instant::now(), 0_u64);
    while shared.waits_on(i) {
        // The part dropped ends the feed.
        if shared.ended.load(Ordering::Acquire) {
            break;
        }
        let message = match link.recv(LOOK) {
            Ok(None) => continue,
            Ok(Some(bytes)) => {
                moved = moved.saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
                shared.moved(fed.member.id, began, moved);
                Message::decode_with(&bytes, &shared.types)
            }
            Err(e) => Err(e),
        };
        let kept = message.is_ok_and(|m| shared.heard(i, m));
        if !kept {
            break;
        }
    }
    // Whatever is left of the member's is read here.
    shared.lose(i);
    drop(fed.link.lock().unwrap_or_else(PoisonError::into_inner).take());
}

impl Shared {
    /// Tells the scan's count that the feed of `member`, begun at `began`,
    /// has taken in `bytes` bytes by now (RULES.md D3575).
    fn moved(&self, member: u32, began: Instant, bytes: u64) {
        if let Some(watching) = self.watch.counted() {
            let micros = u64::try_from(began.elapsed().as_micros()).unwrap_or(u64::MAX);
            watching.member_moved(u64::from(member), (micros, bytes));
        }
    }

    /// Whether a morsel placed on the member of place `i` is still to be
    /// given back by it.
    fn waits_on(&self, i: usize) -> bool {
        self.slots().iter().any(|s| matches!(s, Slot::Asked(at) | Slot::Started(at, _) if *at == i))
    }

    /// Takes in `message` from the member of place `i`, and answers
    /// whether the part goes on with it. One it declines, or a message it
    /// does not send, ends it.
    pub(super) fn heard(&self, i: usize, message: Message) -> bool {
        let at = |m: u32| usize::try_from(m).unwrap_or(usize::MAX);
        let mut slots = self.slots();
        match message {
            Message::Opened(_) => {
                if let Some(fed) = self.fed.get(i) {
                    fed.answer.store(OPENED, Ordering::Release);
                }
                drop(slots);
                self.landed.notify_all();
                return true;
            }
            Message::Started(m) => {
                if let Some(slot) = slots.get_mut(at(m))
                    && matches!(slot, Slot::Asked(p) if *p == i)
                {
                    *slot = Slot::Started(i, Vec::new());
                }
            }
            Message::Rows(m, rows) => {
                if let Some(Slot::Started(p, kept)) = slots.get_mut(at(m))
                    && *p == i
                {
                    kept.extend(rows);
                }
            }
            Message::Done(m, counts, tally, failed) => {
                if let Some(slot) = slots.get_mut(at(m))
                    && matches!(slot, Slot::Started(p, _) if *p == i)
                {
                    let Slot::Started(_, rows) = std::mem::replace(slot, Slot::Lost) else { return true };
                    let lost = failed.is_some();
                    if failed.is_none() {
                        *slot = Slot::Landed(i, rows, counts, tally);
                    }
                    drop(slots);
                    // A morsel failed is to be read here, so it is released
                    // now and the member's run goes on past it (RULES.md
                    // D1514). A whole one is released as it is taken.
                    if lost {
                        self.release(i, at(m));
                    }
                    self.landed.notify_all();
                }
            }
            Message::Declined(_) | Message::Open(_) | Message::Release(_) => return false,
        }
        true
    }
}
