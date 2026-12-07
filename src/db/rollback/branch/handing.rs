//! \[EXTENSION\] (RULES.md D3789, D3790) A hand-off: the keys of one end
//! of a range, or all of them, given to the range next to that end or to
//! a range made new, online, by the writer of the range giving them. It
//! is a split, a merge or a move of a boundary, as the statements of
//! `statements.rs` run it. It follows the migration of Albatross (Das,
//! Nishimura, Agrawal and El Abbadi, VLDB 2011): a copy of the rows as of
//! one snapshot, then the source's log read on from there until little
//! is left, then a short cutover with both ranges' bounds locks closed
//! (`span/gate.rs`).
//!
//! The rows go to the target in one branch of the hand-off's own
//! transaction (`moved.rs`), so the target shows none until it commits.
//! At the cutover the source logs its bounds narrowed, naming the keys it
//! handed and its peer, deletes the rows of those keys, and commits the
//! transaction over both ranges (RULES.md D3776). The target then takes
//! the keys in its bounds, the source forgets them, and both locks open.
//! A source that finds keys still named handed, as after a crash, ends the
//! hand-off first (`resumed.rs`).

mod control;
mod joined;
mod moved;
mod resumed;
mod served;
mod statements;

use std::sync::Arc;
use std::time::Duration;

use control::Control;
use moved::{Moving, Which};

use crate::ast::IsolationLevel;
use crate::db::session::TransactionMode;
use crate::db::{Database, Session, State};
use crate::error::{Code, Result, SqlError};
use crate::span::bounds::State as RangeState;
use crate::span::gate::Bounded;
use crate::span::{Bounds, Interval, Ranger};

/// \[DESIGN\] The most times the log is read on before the cutover. Each
/// reading sends again what changed during the one before, so they
/// shrink while the source writes slower than it sends; past this many,
/// the cutover sends what is left.
const ROUNDS: usize = 8;

/// The error of a hand-off refused.
pub(super) fn refused(why: &str) -> SqlError {
    SqlError::new(Code::Unsupported, format!("[EXTENSION] RULES.md D3790: {why}"))
}

/// \[EXTENSION\] What a hand-off changes: the source's bounds as it hands
/// the keys and once it has, and the target's once it took them.
pub(super) struct Plan {
    /// The source's bounds as they were.
    pub(super) was: Bounds,
    /// Its bounds from the cutover until the target took the keys.
    pub(super) handing: Bounds,
    /// Its bounds once the target took them.
    pub(super) after: Bounds,
    /// The target's bounds once it took them.
    pub(super) target: Bounds,
    /// The ranges next to the source or the target that name another now:
    /// each, the range it named, and the one it names in its place.
    pub(super) relinks: Vec<Relink>,
}

/// A range next to the source or the target of a hand-off, the range it
/// named, and the one it names in its place.
pub(super) type Relink = (u64, u64, u64);

impl Database {
    /// \[EXTENSION\] Gives `keys`, of this database's own range, to the
    /// range `to` (RULES.md D3789): its range next to the end of its keys
    /// `keys` are at, or a range never given bounds, which takes this
    /// range's catalog first, or a range a split began to make.
    ///
    /// # Errors
    ///
    /// SQLCODE -900 if the range holds no bounds that hold `keys` at one
    /// of their ends, or `to` is no range that may take them. SQLCODE -911
    /// if a bounds lock could not close within LOCKS.TIMEOUT_MS, the
    /// hand-off then undone. SQLCODE -919 if a range's writer cannot be
    /// reached. A copy's, a write's or a commit's error.
    pub fn give_keys(&self, to: u64, keys: Interval) -> Result<()> {
        let st = self.snapshot()?;
        let ranger = st.jobs.ranging().get().ok_or_else(|| refused("the database spans no ranges"))?;
        let _one = st.jobs.ranging().handing().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        self.resume_handing(&*ranger)?;
        let mut own = self.span_bounds().ok_or_else(|| refused("the range was given no bounds"))?;
        let control = Control::open(&*ranger, to, st.types.clone())?;
        let plan = self.hand_plan(&st, &mut own, (to, &keys), &control)?;
        self.hand(&st, (&control, &*ranger), &plan, keys)
    }

    /// Runs the hand-off `plan` of `keys`, its target reached by `control`.
    fn hand(&self, st: &Arc<State>, (control, ranger): (&Control, &dyn Ranger), plan: &Plan, keys: Interval) -> Result<()> {
        let mover = self.mover(st)?;
        let wait = joined::lock_wait(st);
        let from = first_unseen(st, wait)?;
        let mut moving = Moving::new(plan.target.range, keys, from);
        let copied = self.copied(&mover, &mut moving);
        let cut = copied.and_then(|()| control.close(wait)).and_then(|()| self.cutover(st, (&mover, &mut moving), plan, (control, wait)));
        if let Err(e) = cut {
            drop(mover.rollback());
            drop(control.reopen());
            return Err(e);
        }
        let ended = control.set(plan.target.clone()).and_then(|()| self.set_span_bounds(plan.after.clone()));
        drop(control.reopen());
        ended?;
        relink(ranger, &st.types, &plan.relinks)
    }

    /// Copies the rows of `moving`'s keys, and reads the log on until
    /// little changes, as the source goes on serving every key.
    fn copied(&self, mover: &Session, moving: &mut Moving) -> Result<()> {
        if moving.from.is_none() {
            return Ok(());
        }
        mover.copy_handed(moving, Which::Keyed)?;
        let few = crate::span::branches::Batch::of(&self.snapshot()?.settings).changes;
        for _ in 0..ROUNDS {
            if mover.tail_handed(moving)? < few {
                break;
            }
        }
        Ok(())
    }

    /// The cutover, the target's bounds lock closed: the source's closed,
    /// the target's catalog found to be this range's (RULES.md D4241), the
    /// last rows sent, its bounds logged as handing the keys, their rows
    /// deleted, and the hand-off's transaction committed. Undone, the
    /// bounds as they were, if any of it fails.
    fn cutover(
        &self,
        st: &Arc<State>,
        (mover, moving): (&Session, &mut Moving),
        plan: &Plan,
        (control, wait): (&Control, Duration),
    ) -> Result<()> {
        let idle = || st.tx.branches.listed().is_empty();
        let _closed = st.jobs.ranging().gate().close(wait, &idle)?;
        self.holds_our_catalog((plan.target.range, control), Code::Conflict, "so the hand-off is undone")?;
        let sent = if moving.from.is_some() {
            mover.copy_handed(moving, Which::Keyless).and_then(|()| mover.tail_handed(moving).map(drop))
        } else {
            mover.copy_handed(moving, Which::All)
        };
        sent?;
        self.set_span_bounds(plan.handing.clone())?;
        let cut = mover.trim_handed(&moving.keys).map(drop).and_then(|()| mover.commit());
        if let Err(e) = cut {
            drop(mover.rollback());
            self.set_span_bounds(plan.was.clone())?;
            return Err(e);
        }
        Ok(())
    }

    /// A session of the database's owner that runs a hand-off: it reads
    /// each statement at a new snapshot, and holds no place in the range's
    /// bounds lock, as it runs while that is closed.
    fn mover(&self, st: &State) -> Result<Session> {
        let owner = st.users.owner().ok_or_else(|| refused("the database has no owner to run a hand-off as"))?;
        let session = self.session(owner);
        session.next.set(Some(TransactionMode::of(IsolationLevel::ReadCommitted)));
        session.inner.borrow_mut().origin.bounded = Bounded::Exempt;
        Ok(session)
    }

    /// The hand-off of `keys` from `own`'s range to `to`, which `control`
    /// reaches. A range never given bounds joins the chain as `own`'s peer,
    /// taking this range's catalog, and is made incoming first
    /// (`joined.rs`). One made incoming before, by a hand-off cut short,
    /// must hold this range's catalog still.
    fn hand_plan(&self, st: &State, own: &mut Bounds, (to, keys): (u64, &Interval), control: &Control) -> Result<Plan> {
        let at = ends(own, keys, to)?;
        let theirs = control.bounds()?;
        let made = match &theirs {
            None => {
                self.join_chain(st, own, (to, control))?;
                true
            }
            Some(t) => t.state == RangeState::Incoming && t.peer == own.range,
        };
        if made && theirs.is_some() {
            let then = "so its keys go to a range made new";
            self.holds_our_catalog((to, control), Code::Unsupported, then)?;
        }
        let plan = plan(own, keys, (to, theirs.as_ref().filter(|_| !made)), at)?;
        if made {
            let empty = Interval { low: keys.low.clone(), high: Some(keys.low.clone()) };
            let incoming = Bounds { state: RangeState::Incoming, peer: own.range, keys: empty, ..plan.target.clone() };
            control.set(incoming)?;
        }
        Ok(plan)
    }
}

/// \[DESIGN\] How often a hand-off looks again for a moment no branch over
/// ranges is prepared on its range.
const LOOK: Duration = Duration::from_millis(10);

/// Where a hand-off reads the log on from, none for a database with no
/// log (`moved::unseen`), taken at a moment no branch over ranges is
/// prepared on the range, waited for up to `wait`.
///
/// # Errors
///
/// SQLCODE -911 if a branch was prepared at every look until `wait` ran
/// out. SQLCODE -922 if a failed sync halted the durable timestamp.
fn first_unseen(st: &State, wait: Duration) -> Result<Option<crate::log::Lsn>> {
    let Some(log) = st.log.as_ref() else { return Ok(None) };
    let deadline = std::time::Instant::now().checked_add(wait);
    loop {
        if let (_, Some(from)) = moved::unseen(st, &**log)? {
            return Ok(Some(from));
        }
        if deadline.is_some_and(|end| std::time::Instant::now() >= end) {
            return Err(crate::span::gate::refused("branches over ranges stayed prepared on the range past LOCKS.TIMEOUT_MS"));
        }
        std::thread::sleep(LOOK);
    }
}

/// \[EXTENSION\] Which end of a range's keys a hand-off gives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum End {
    /// Every key.
    Whole,
    /// Those from a key up to its last.
    Upper,
    /// Those from its least up to a key.
    Lower,
}

/// Which end of `own`'s keys `keys` are, refused if they are none or
/// `to` is its own range.
pub(super) fn ends(own: &Bounds, keys: &Interval, to: u64) -> Result<End> {
    if own.state != RangeState::Serving || own.handing.is_some() {
        return Err(refused("a range hands off keys only while it serves its own"));
    }
    if to == own.range || to == 0 {
        return Err(refused("a range hands its keys to another range"));
    }
    if keys.is_empty() || !own.keys.contains(keys) {
        return Err(refused("a range hands off only keys it holds"));
    }
    if *keys == own.keys {
        Ok(End::Whole)
    } else if keys.high == own.keys.high {
        Ok(End::Upper)
    } else if keys.low == own.keys.low {
        Ok(End::Lower)
    } else {
        Err(refused("a range hands off keys at one end of its own, so each range's keys stay one interval"))
    }
}

/// The plan of handing `keys`, at the `at` end of `own`'s, to `to`, whose
/// bounds are `theirs`, or none for a range made new for it. While it
/// hands them the source names the ranges next to it as before, and its
/// peer for the keys handed, so its bounds as they were are known again
/// from them (`resumed.rs`).
pub(super) fn plan(own: &Bounds, keys: &Interval, (to, theirs): (u64, Option<&Bounds>), at: End) -> Result<Plan> {
    let empty = |low: &[u8]| Interval { low: low.to_vec(), high: Some(low.to_vec()) };
    let (target, mut relinks) = match theirs {
        None => made_target(own, keys, to, at),
        Some(t) => next_target(own, keys, t, at)?,
    };
    let (handing, after) = match at {
        End::Whole => {
            let gone = Bounds { state: RangeState::Merging, keys: empty(&own.keys.low), peer: to, ..own.clone() };
            (Bounds { handing: Some(keys.clone()), ..gone.clone() }, Bounds { state: RangeState::Forwarded, ..gone })
        }
        End::Upper => {
            let kept = Interval { low: own.keys.low.clone(), high: Some(keys.low.clone()) };
            let handing = Bounds { keys: kept.clone(), peer: to, handing: Some(keys.clone()), ..own.clone() };
            (handing, Bounds { keys: kept, above: to, peer: 0, ..own.clone() })
        }
        End::Lower => {
            let low = keys.high.clone().ok_or_else(|| refused("the keys handed have an end"))?;
            let kept = Interval { low, high: own.keys.high.clone() };
            let handing = Bounds { keys: kept.clone(), peer: to, handing: Some(keys.clone()), ..own.clone() };
            (handing, Bounds { keys: kept, below: to, peer: 0, ..own.clone() })
        }
    };
    relinks.retain(|(range, ..)| *range != 0);
    Ok(Plan { was: own.clone(), handing, after, target, relinks })
}

/// The bounds of `to`, a range made new to take `keys` at the `at` end of
/// `own`'s, and the ranges that name it in place of `own`'s.
fn made_target(own: &Bounds, keys: &Interval, to: u64, at: End) -> (Bounds, Vec<Relink>) {
    match at {
        End::Whole => {
            (Bounds::serving(to, keys.clone(), (own.below, own.above)), vec![(own.below, own.range, to), (own.above, own.range, to)])
        }
        End::Upper => (Bounds::serving(to, keys.clone(), (own.range, own.above)), vec![(own.above, own.range, to)]),
        End::Lower => (Bounds::serving(to, keys.clone(), (own.below, own.range)), vec![(own.below, own.range, to)]),
    }
}

/// The bounds of `theirs`, the range next to the `at` end of `own`'s
/// keys, once it took `keys`, and the ranges that name it in place of
/// `own`'s.
fn next_target(own: &Bounds, keys: &Interval, theirs: &Bounds, at: End) -> Result<(Bounds, Vec<Relink>)> {
    if theirs.state != RangeState::Serving || theirs.handing.is_some() {
        return Err(refused("the range taking keys serves its own"));
    }
    let above = theirs.range == own.above && own.keys.high.as_deref() == Some(theirs.keys.low.as_slice());
    let below = theirs.range == own.below && theirs.keys.high.as_deref() == Some(own.keys.low.as_slice());
    match at {
        End::Upper | End::Whole if above => {
            let below_now = if at == End::Whole { own.below } else { own.range };
            let grown =
                Bounds { keys: Interval { low: keys.low.clone(), high: theirs.keys.high.clone() }, below: below_now, ..theirs.clone() };
            let relinks = if at == End::Whole { vec![(own.below, own.range, theirs.range)] } else { Vec::new() };
            Ok((grown, relinks))
        }
        End::Lower | End::Whole if below => {
            let above_now = if at == End::Whole { own.above } else { own.range };
            let grown =
                Bounds { keys: Interval { low: theirs.keys.low.clone(), high: keys.high.clone() }, above: above_now, ..theirs.clone() };
            let relinks = if at == End::Whole { vec![(own.above, own.range, theirs.range)] } else { Vec::new() };
            Ok((grown, relinks))
        }
        End::Whole | End::Upper | End::Lower => {
            Err(refused("a range hands keys at an end of its own to the range next to that end, or to a range made new"))
        }
    }
}

/// Has each range of `relinks` name another next to it in place of one.
pub(super) fn relink(ranger: &dyn Ranger, types: &crate::value::types::TypeRegistry, relinks: &[(u64, u64, u64)]) -> Result<()> {
    for &(range, was, now) in relinks {
        Control::open(ranger, range, types.clone())?.neighbour(was, now)?;
    }
    Ok(())
}
