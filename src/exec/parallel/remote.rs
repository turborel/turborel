//! \[EXTENSION\] (RULES.md D1514) A pipeline's morsels run on members of
//! its replica group. A part the planner spread (`physical/parallel/
//! spread.rs`) places some of its morsels on members that have applied the
//! log through the statement's snapshot (`parts.rs`), in proportion to
//! their threads (`remote/placed.rs`). One thread for each member feeds it
//! the morsels placed on it and takes in the rows each gives back
//! (`remote/feed.rs`). The part waits as it starts for every member to
//! open it, decline it or be lost, so a member that opened it has its
//! morsels waited for, not read here before it could begin them. A thread
//! here taking a morsel placed on a member takes its rows once they came
//! whole, and waits for them while the member has the part open. It runs
//! the morsel itself if the member declined the part, failed the morsel
//! or was lost. So every morsel is read once, here or on one
//! member, and gives the rows it gives here, as each member reads the
//! same rows of the same tables in the same snapshot. Whoever reads the
//! pipeline reads them as a morsel's own, in the order of their numbers.
//!
//! A member runs its morsels in their order, at most twice its threads
//! ahead of those taken here, each taken one told it, so what waits here
//! to be taken is bounded as a part's morsels gathered ahead are
//! (RULES.md D1155). A morsel's counted steps are counted as its rows are
//! taken (RULES.md D378), and an analyzed plan notes how many morsels
//! members gave and how many ran here in their place (RULES.md D620).

mod feed;
mod placed;
mod progressed;
mod served;
#[cfg(test)]
mod tests;

pub(crate) use progressed::source;
pub(crate) use served::served;

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use super::pipeline::{Pipeline, Step};
use crate::error::Result;
use crate::exec::Db;
use crate::noted::{Noted, Notes};
use crate::parts::wire::{Message, Open};
use crate::parts::{PartLink, asked};
use crate::physical::Plan;
use crate::storage::{Row, Tally};
use crate::txn::{Stop, TxId};
use crate::value::types::TypeRegistry;

/// \[DESIGN\] (RULES.md D3936) How long a thread waiting for a member's
/// morsel waits before it looks at its statement's cancellation again. A
/// morsel landing or a member's answer wakes it, so the wait bounds only
/// how late a cancel is seen, as a lock wait's does.
const LOOK: Duration = crate::txn::STOP_POLL;

/// Where a morsel is, as the threads here see it.
enum Slot {
    /// Read here.
    Here,
    /// Placed on the member of this place, which has not begun it.
    Asked(usize),
    /// Begun by the member, with the rows it gave so far.
    Started(usize, Vec<Row>),
    /// Given whole by the member of this place, with what its counted
    /// steps counted and its tally, if it told one (RULES.md D1580).
    Landed(usize, Vec<Row>, Vec<u64>, Option<Tally>),
    /// Placed on a member that declined it, failed it or was lost, so read
    /// here.
    Lost,
    /// Taken.
    Taken,
}

/// What a member gave of a morsel, its rows, what its counted steps
/// counted and then its part's rows read, its tally, if it told one, and
/// the member's number.
type Landed = (Vec<Row>, Vec<u64>, Option<Tally>, u32);

/// A member a part's morsels are placed on, and its link while it is fed.
struct Fed {
    member: crate::parts::Member,
    link: Mutex<Option<Arc<dyn PartLink>>>,
    /// What it answered the part, `ASKING` until it does.
    answer: AtomicU8,
}

/// What a member answered a part. It has not yet, it opened the part and
/// reads its morsels, or it declined it or was lost.
const ASKING: u8 = 0;
const OPENED: u8 = 1;
const GONE: u8 = 2;

/// What a part's threads here and its feeders share.
struct Shared {
    slots: Mutex<Vec<Slot>>,
    landed: Condvar,
    fed: Vec<Fed>,
    stop: Option<Arc<Stop>>,
    notes: Option<Arc<Notes>>,
    /// Set as the part is dropped, after which no member is fed.
    ended: AtomicBool,
    /// The kinds of type beyond the standard, as a VECTOR, of the values
    /// of the rows members give back.
    types: TypeRegistry,
    /// \[EXTENSION\] The count of the pipeline's scan, which each member's
    /// feed tells what it moved beside (RULES.md D3575).
    watch: crate::physical::Watch,
}

/// \[EXTENSION\] A pipeline's morsels placed on members, as the module
/// says. Dropped, it closes every member's link, which ends the part on
/// it.
pub(super) struct Remote {
    shared: Arc<Shared>,
    /// \[EXTENSION\] The count of the pipeline's scan, which each member's
    /// rows read are told beside (RULES.md D2645).
    watch: crate::physical::Watch,
    /// \[EXTENSION\] The database's clock, to which each member's CPU
    /// time of a morsel is added (RULES.md D3579).
    clocks: Arc<crate::threads::Clocks>,
}

impl Remote {
    /// The morsels of `pipeline`, the stream `plan` of the statement of
    /// `tx`, run on `degree` threads here, placed on up to `db.spread()`
    /// members, if any is linked and the part can be sent (`parts/asked.rs`).
    /// None if no morsel is placed.
    pub(super) fn start(plan: &Plan, pipeline: &Pipeline, (db, tx): (&Db, TxId), degree: usize) -> Option<Remote> {
        let count = pipeline.count();
        if count <= degree {
            return None;
        }
        let spreader = db.jobs.spreading().get()?;
        let spread = db.spread();
        let mut members: Vec<_> = spreader.members().into_iter().take(spread.members).collect();
        // Each member asked for its share of the part's room (RULES.md D1518).
        let each = asked::shares(spread.room, members.iter().map(|&member| asked::workers(db, degree, member)));
        members.truncate(each.len());
        if members.is_empty() {
            return None;
        }
        let fragment = pipeline.fragment(plan, (db, tx))?;
        let asking = asked::asking(fragment, (db, tx))?;
        let places = placed::placed(count, degree, &each);
        let slots = places.iter().map(|p| p.map_or(Slot::Here, Slot::Asked)).collect();
        let fed = members.iter().map(|&member| Fed { member, link: Mutex::new(None), answer: AtomicU8::new(ASKING) }).collect();
        let notes = crate::noted::noting();
        let watch = source(plan).cloned().unwrap_or_default();
        let shared = Arc::new(Shared {
            slots: Mutex::new(slots),
            landed: Condvar::new(),
            fed,
            stop: db.tx.stop_of(tx),
            notes,
            ended: AtomicBool::new(false),
            types: db.types.clone(),
            watch: watch.clone(),
        });
        for (i, member) in members.into_iter().enumerate() {
            // A morsel placed on a member is one a u32 numbers (`placed.rs`).
            let morsels = places.iter().enumerate().filter(|(_, p)| **p == Some(i)).filter_map(|(m, _)| u32::try_from(m).ok()).collect();
            let workers = each.get(i).copied().unwrap_or(1);
            let open = Open { workers: u32::try_from(workers).unwrap_or(u32::MAX), morsels, ..asking.open.clone() };
            let (shared_for, spreader_for) = (Arc::clone(&shared), Arc::clone(&spreader));
            let started = crate::threads::part_thread(&member.id.to_string(), move || feed::feed(&shared_for, i, &*spreader_for, open));
            if started.is_err() {
                shared.lose(i);
            }
        }
        // Every member answers before a morsel is read here, so none a
        // member opens is read twice. One declined or lost is read here and
        // noted so, as EXPLAIN ANALYZE shows.
        shared.answered();
        Some(Remote { shared, watch, clocks: Arc::clone(db.jobs.workers().clocks()) })
    }

    /// The rows morsel `n` gave on a member, what its counted steps
    /// counted and its tally, waiting for them if the member began it. None if it is to
    /// be read here, as it was placed here, the member has not begun it,
    /// or it was lost.
    ///
    /// # Errors
    ///
    /// SQLCODE -920 if the statement is canceled while it waits.
    fn take(&self, n: usize) -> Result<Option<Landed>> {
        let shared = &*self.shared;
        let mut slots = shared.slots();
        loop {
            let Some(slot) = slots.get_mut(n) else { return Ok(None) };
            match slot {
                Slot::Here | Slot::Taken => return Ok(None),
                Slot::Lost => {
                    *slot = Slot::Here;
                    crate::noted::add(shared.notes.as_deref(), Noted::Rerun, 1);
                    return Ok(None);
                }
                Slot::Asked(i) if shared.fed.get(*i).is_some_and(|f| f.answer.load(Ordering::Acquire) == OPENED) => {
                    if let Some(stop) = &shared.stop {
                        stop.check()?;
                    }
                    slots = shared.landed.wait_timeout(slots, LOOK).unwrap_or_else(PoisonError::into_inner).0;
                }
                Slot::Asked(i) => {
                    let i = *i;
                    *slot = Slot::Here;
                    drop(slots);
                    shared.release(i, n);
                    return Ok(None);
                }
                Slot::Landed(..) => {
                    let Slot::Landed(i, rows, counts, tally) = std::mem::replace(slot, Slot::Taken) else { return Ok(None) };
                    drop(slots);
                    shared.release(i, n);
                    crate::noted::add(shared.notes.as_deref(), Noted::Members, 1);
                    let member = shared.fed.get(i).map_or(0, |f| f.member.id);
                    return Ok(Some((rows, counts, tally, member)));
                }
                Slot::Started(..) => {
                    if let Some(stop) = &shared.stop {
                        stop.check()?;
                    }
                    slots = shared.landed.wait_timeout(slots, LOOK).unwrap_or_else(PoisonError::into_inner).0;
                }
            }
        }
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        self.shared.ended.store(true, Ordering::Release);
        for fed in &self.shared.fed {
            drop(fed.link.lock().unwrap_or_else(PoisonError::into_inner).take());
        }
    }
}

impl Shared {
    /// The morsels' places, a panic in a feeder having poisoned none.
    fn slots(&self) -> MutexGuard<'_, Vec<Slot>> {
        self.slots.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Tells the member of place `i` that morsel `n` is not wanted of it
    /// any more, taken or to be read here. A link lost is the feeder's to
    /// find.
    fn release(&self, i: usize, n: usize) {
        let Some(fed) = self.fed.get(i) else { return };
        let link = fed.link.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if let (Some(link), Ok(n)) = (link, u32::try_from(n)) {
            let _ = link.send(Message::Release(n).encode());
        }
    }

    /// Waits until every member answered the part, opening it, declining
    /// it or lost, or the statement is canceled, which its morsels then
    /// find as they are taken.
    fn answered(&self) {
        let mut slots = self.slots();
        while self.fed.iter().any(|f| f.answer.load(Ordering::Acquire) == ASKING) {
            if self.stop.as_ref().is_some_and(|s| s.check().is_err()) {
                return;
            }
            slots = self.landed.wait_timeout(slots, LOOK).unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    /// Takes every morsel of the member of place `i` not yet given whole
    /// back to be read here, as the member declined the part or was lost.
    fn lose(&self, i: usize) {
        if let Some(fed) = self.fed.get(i) {
            fed.answer.store(GONE, Ordering::Release);
        }
        let mut slots = self.slots();
        for slot in slots.iter_mut() {
            if matches!(slot, Slot::Asked(at) | Slot::Started(at, _) if *at == i) {
                *slot = Slot::Lost;
            }
        }
        drop(slots);
        self.landed.notify_all();
    }
}

impl Pipeline {
    /// \[EXTENSION\] (RULES.md D1507, D1510) The bytes of the fragment a
    /// member runs morsels of it by, of the stream `plan` of the statement
    /// of `tx`, its quiet subqueries settled and its built operands sent as
    /// the rows it built. None if a member cannot run it alone.
    fn fragment(&self, plan: &Plan, (db, tx): (&Db, TxId)) -> Option<Vec<u8>> {
        use crate::spread::fragment;
        let settled = fragment::settled(plan, (db, tx)).ok()?;
        let sent = fragment::broadcast(&settled, self.built_rows()?)?;
        fragment::encode(&sent, db, &self.cuts()?)
    }

    /// \[EXTENSION\] (RULES.md D1514) It, the stream `plan` of the
    /// statement of `tx` run on `degree` threads, with some of its morsels
    /// placed on members of its group if the part spreads (`Db::spread`).
    /// A pipeline over a hash join built in passes is not spread, as its
    /// passes' morsels are its own (RULES.md D1240).
    pub(super) fn spread(mut self, plan: &Plan, (db, tx): (&Db, TxId), degree: usize) -> Pipeline {
        if db.spread().members > 0 && self.passes.is_none() && self.remote.is_none() {
            self.remote = Remote::start(plan, &self, (db, tx), degree).map(Arc::new);
        }
        self
    }

    /// \[EXTENSION\] The rows of morsel `n` a member gave, if it was read
    /// on one, its counted steps counted of it as they are taken, and its
    /// tally kept as its split's (RULES.md D1580).
    ///
    /// # Errors
    ///
    /// SQLCODE -920 if the statement is canceled while it waits for them.
    pub(super) fn landed(&self, n: usize) -> Result<Option<Vec<Row>>> {
        let Some(remote) = &self.remote else { return Ok(None) };
        let Some((rows, counts, tally, member)) = remote.take(n)? else { return Ok(None) };
        if let Some(tally) = tally {
            self.tallied(n, tally);
        }
        // A member counts the counted steps of every branch, in order, and
        // only those of the morsel's branch count any row.
        let counted =
            self.branches.iter().flat_map(|b| &b.steps).filter_map(|s| if let Step::Count(count) = s { Some(count) } else { None });
        let mut steps = 0_usize;
        for (count, &stepped) in counted.zip(&counts) {
            count.stepped(stepped);
            steps = steps.saturating_add(1);
        }
        remote.told(member, &counts, steps);
        Ok(Some(rows))
    }
}
