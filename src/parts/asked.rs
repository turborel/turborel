//! \[EXTENSION\] A part asked of a member, from both ends (RULES.md D1512,
//! D1516). The node gathering a part writes what opens it (`asking`). A
//! member serves it (`serve`). It reads the part only once it has applied
//! the log through the part's position, waiting a bounded time for that,
//! at the part's own snapshot, and as the asking session's authorization
//! identifier and role, which must hold SELECT on every table the part
//! reads. Else it declines the part, which the asker reads itself.

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::catalog::{Who, applicable};
use crate::db::{Database, State};
use crate::error::Result;
use crate::exec::Db;
#[cfg(feature = "test-hooks")]
use crate::parts::behind::holds;
use crate::parts::wire::{Message, Open};
use crate::parts::{Member, PartLink};
use crate::physical::Count;
use crate::spread::fragment::{self, Fragment};
use crate::txn::{Stop, TxId, Txn};

/// \[DESIGN\] (RULES.md D3936) How long a member waiting to have applied
/// through a part's position waits between two looks, as a READ_AFTER
/// wait does. Nothing wakes it as the log is applied, so the look is late
/// by up to its period, which the part's start then waits. A look is a
/// wake of a thread and a read of a position, a few microseconds (Li,
/// Ding and Shen, "Quantifying the cost of context switch", ExpCS 2007),
/// so at 5 ms a waiter spends about a thousandth of a processor, and the
/// delay stays within one commit's flush and round trip to its group.
const LOOK: Duration = Duration::from_millis(5);

/// What opens a part on each member, its morsels and threads aside.
pub(crate) struct Asking {
    pub(crate) open: Open,
}

/// The threads `member` is asked to give a part of `db` run on `degree`
/// threads here, as `threads` counts them.
pub(crate) fn workers(db: &Db, degree: usize, member: Member) -> usize {
    threads(db.settings.count(crate::settings::EXECUTOR_SPREAD_WORKERS), member.threads, degree)
}

/// \[EXTENSION\] (RULES.md D1518) The threads each member is asked for of
/// a part's `room`, the members giving the threads `each` in turn. Each
/// is asked for as many as it gives while any are left, the last a share,
/// and the members past the room are asked for none and left out.
pub(crate) fn shares(room: usize, each: impl IntoIterator<Item = usize>) -> Vec<usize> {
    let mut left = room;
    each.into_iter()
        .map_while(|w| {
            let share = w.min(left);
            left = left.saturating_sub(share);
            (share > 0).then_some(share)
        })
        .collect()
}

/// \[EXTENSION\] (RULES.md D1518) The threads a member gives a part run
/// on `degree` threads here. They are `set`, EXECUTOR.SPREAD_WORKERS, if it
/// is not 0, else those the member `stated` as its link opened, else as
/// many as here. A member stating 0 states none, and a count is at least
/// one, so no bound divides by none.
pub(crate) fn threads(set: usize, stated: Option<u32>, degree: usize) -> usize {
    if set > 0 {
        return set;
    }
    stated.filter(|&n| n > 0).map_or(degree, |n| usize::try_from(n).unwrap_or(usize::MAX)).max(1)
}

/// What opens the part whose fragment is `fragment`, of the statement of
/// `tx` in `db`. None if the database keeps no log, which a member
/// follows, or the session's authorization is not known.
pub(crate) fn asking(fragment: Vec<u8>, (db, tx): (&Db, TxId)) -> Option<Asking> {
    let (snapshot, position) = db.snapshot_value(tx)?;
    let asker = db.tx.stop_of(tx)?.asker()?;
    let open = Open { snapshot, position: position.0, auth: asker.auth, role: asker.role, workers: 0, morsels: Vec::new(), fragment };
    Some(Asking { open })
}

/// \[EXTENSION\] Serves the part `link` asks of `db`, waiting at most
/// `catch_up` to have applied through its position. A part it cannot
/// read as asked is declined.
///
/// # Errors
///
/// SQLCODE -910 if the database is closed.
pub(crate) fn serve(db: &Database, link: &Arc<dyn PartLink>, catch_up: Duration) -> Result<()> {
    // [EXTENSION] It serves this database alone while the part runs (RULES.md D3570).
    let _clocked = db.cpu_clocked();
    let Some(open) = opened(link) else { return Ok(()) };
    let st = db.snapshot()?;
    let ready = caught_up(db, awaited(&st, &open), catch_up)?;
    let begun = ready.then(|| begun(&st, &open)).flatten();
    let Some((txn, stop, (part, read), workers)) = begun else {
        drop(link.send(Message::Declined("[EXTENSION] it cannot read the part as asked".to_owned()).encode()));
        return Ok(());
    };
    let ran = if link.send(Message::Opened(u32::try_from(workers).unwrap_or(u32::MAX)).encode()).is_ok() {
        crate::exec::served(&st, (part, txn.id, &stop, read), (&open.morsels, workers), link)
    } else {
        Ok(())
    };
    // It changed nothing, so it ends as it began. A run not started leaves
    // the link to close as this returns, and the asker reads the part.
    st.rollback(&txn).and(ran)
}

/// The part's open message, the first `link` carries. None if the link
/// ends first or carries another.
fn opened(link: &Arc<dyn PartLink>) -> Option<Open> {
    loop {
        match link.recv(LOOK) {
            Ok(None) => {}
            Ok(Some(bytes)) => return if let Ok(Message::Open(open)) = Message::decode(&bytes) { Some(open) } else { None },
            Err(_) => return None,
        }
    }
}

/// The position a member waits to have applied before it serves `open`,
/// a part asked of `st`. It is the part's own, or one never reached while
/// a test holds the members behind on a table the part reads.
fn awaited(st: &State, open: &Open) -> u64 {
    if holds(st, open) { u64::MAX } else { open.position }
}

/// Whether a test holds the members behind on a table `open` reads. Only
/// the test hooks hold any (`parts/behind.rs`).
#[cfg(not(feature = "test-hooks"))]
const fn holds(_: &State, _: &Open) -> bool {
    false
}

/// Whether `db` has applied its group's log through `position`, waiting
/// at most `wait` for it.
fn caught_up(db: &Database, position: u64, wait: Duration) -> Result<bool> {
    let until = Instant::now().checked_add(wait);
    loop {
        let over = until.is_none_or(|u| Instant::now() >= u);
        if let Some(ready) = looked(db.applied_position()?, position, over) {
            return Ok(ready);
        }
        std::thread::sleep(LOOK);
    }
}

/// \[EXTENSION\] (RULES.md D1512) What a member having applied through
/// `applied`, if it follows a log, finds of a part's `position` at one
/// look. It serves once it applied through the position, and declines
/// once it did not and its wait is `over`. Else it looks again.
fn looked(applied: Option<u64>, position: u64, over: bool) -> Option<bool> {
    if applied.is_some_and(|at| at >= position) {
        return Some(true);
    }
    over.then_some(false)
}

/// A part begun on a member, its transaction, the stop canceling it, the
/// part with the count of its scan's rows, and the threads it is given.
type Begun = (Txn, Arc<Stop>, (crate::exec::CutPart, Count), usize);

/// The part `open` asks of `st`, begun at its snapshot, as `Begun` holds
/// it. None if it cannot be read as asked.
fn begun(st: &Arc<State>, open: &Open) -> Option<Begun> {
    let stop = Arc::new(Stop::default());
    let txn = st.begin_at(open.snapshot, (st.lock_wait(), crate::txn::Reading::Snapshot, Arc::clone(&stop)))?;
    let workers = usize::try_from(open.workers).unwrap_or(usize::MAX).clamp(1, crate::physical::parallel::workers_of(st).max(1));
    // [EXTENSION] Its scan counts the rows it reads here, told with each morsel (RULES.md D2645).
    let read = Count::alone(workers);
    let part = fragment::decode(&open.fragment, st).ok().filter(|f| allowed(st, open, f) && locked(st, &txn, f));
    let cut = part.and_then(|f| {
        if let Some(watch) = crate::exec::part_source(&f.plan) {
            watch.give(read.clone());
        }
        crate::exec::CutPart::of(&f.plan, (&f.db(st), txn.id), &f.cuts).ok().flatten()
    });
    let Some(cut) = cut else {
        drop(st.rollback(&txn));
        return None;
    };
    Some((txn, stop, (cut, read), workers))
}

/// \[EXTENSION\] (RULES.md D1516) Whether the authorization identifier and
/// role `open` names hold SELECT on every table `part` reads, in `st`'s
/// catalog. Never the member's own.
fn allowed(st: &State, open: &Open, part: &Fragment) -> bool {
    let roles = st.catalog.roles();
    let who = Who { auth: &open.auth, role: open.role.as_deref(), roles };
    part.tables.iter().all(|t| applicable(st.catalog.as_ref(), who, &t.name).0.select)
}

/// Whether `txn` could take its read of every table `part` reads, as a
/// statement's binding takes them.
fn locked(st: &State, txn: &Txn, part: &Fragment) -> bool {
    part.tables.iter().all(|t| st.read_lock(txn, &t.name).is_ok())
}

// Unit tests of a member's look at a part's position (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::{looked, shares, threads};

    /// Verifies: [EXTENSION] RULES.md D1518 (MC/DC). Members share a
    /// part's room in turn. Of twelve threads, members giving four and
    /// eight are asked for both, and of eleven the second for seven, its
    /// share. Of four the second is left out, as none are left, and of
    /// none every member is.
    #[test]
    fn members_are_asked_for_their_share_of_the_room() {
        assert_eq!(shares(12, [4, 8]), [4, 8], "both whole");
        assert_eq!(shares(11, [4, 8]), [4, 7], "the second a share");
        assert_eq!(shares(4, [4, 8]), [4], "none left for the second");
        assert_eq!(shares(0, [4, 8]), [0_usize; 0], "no room");
    }

    /// Verifies: [EXTENSION] RULES.md D1518 (MC/DC). A member of a part on
    /// one thread here gives the four threads it stated with
    /// EXECUTOR.SPREAD_WORKERS at 0, so its statement decides. Stating none
    /// it gives the one here, and stating 0 it gives the two here of a part
    /// on two, as stating none. The setting at
    /// 3 gives 3 whatever it stated, so the setting decides. The threads
    /// here at 0 are still one.
    #[test]
    fn a_member_gives_the_threads_set_else_stated_else_those_here() {
        assert_eq!(threads(0, Some(4), 1), 4, "stated");
        assert_eq!(threads(0, None, 1), 1, "none stated");
        assert_eq!(threads(0, Some(0), 2), 2, "0 stated, as none");
        assert_eq!(threads(3, Some(4), 1), 3, "the setting over what it stated");
        assert_eq!(threads(3, None, 1), 3, "the setting over none stated");
        assert_eq!(threads(0, None, 0), 1, "at least one");
    }

    /// Verifies: [EXTENSION] RULES.md D1512 (MC/DC). A member serves a part
    /// once it applied the log through the part's position, declines it
    /// once it did not and its wait is over, and else looks again. Applied
    /// through 10 of position 10 serves, wait over or not, and applied
    /// through 9 declines with the wait over, so the position decides. Applied
    /// through 9 looks again with the wait not over, so the wait decides. A
    /// member following no log has applied nothing, and declines as its wait
    /// is over.
    #[test]
    fn a_member_serves_once_applied_through_and_declines_once_its_wait_is_over() {
        assert_eq!(looked(Some(10), 10, false), Some(true), "applied through, waiting");
        assert_eq!(looked(Some(10), 10, true), Some(true), "applied through, the wait over");
        assert_eq!(looked(Some(9), 10, true), Some(false), "behind, the wait over");
        assert_eq!(looked(Some(9), 10, false), None, "behind, waiting");
        assert_eq!(looked(None, 10, true), Some(false), "no log, the wait over");
        assert_eq!(looked(None, 10, false), None, "no log, waiting");
    }
}
