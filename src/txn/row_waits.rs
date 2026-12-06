//! \[DESIGN\] Row waits on the writer's own signal, in the order they began
//! (RULES.md D28, D442). A transaction that would change a row another
//! open transaction changed waits for that transaction to end. Each open
//! transaction has an end of its own (`Ending`), which the waiters for its
//! rows queue on, each with a ticket. When it ends, the waiters go on one at
//! a time in ticket order, each once the one before it has tried its write
//! again (`Turn`). So the first to wait writes first, and the others queue
//! behind it as its writer, rather than every waiter of a table waking at
//! every release of the table's lock. Each waiter sleeps on a signal of its
//! own, so a turn passed wakes the one waiter whose turn it is, not the
//! whole line (RULES.md D449). A waiter whose turn's write is made hands
//! the waiters behind it for the same row to its own end, unwoken, so a hot
//! row's line moves from writer to writer without each waiter waking to
//! find the next (RULES.md D743). A row waited for is claimed for the
//! first in its line, so a writer that comes later queues behind the line
//! rather than writing the row between its writer's end and the first
//! waiter's write, once that waiter was overtaken already (`claims.rs`,
//! RULES.md D456).

mod claims;
mod overtaken;

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use self::claims::{Claim, Claims};
use super::{LockWait, Stop, TxId, Txn};
use crate::catalog::QualifiedName;
use crate::error::{Code, Result, SqlError};
use crate::hash::xxhash::Xxh3Map;
use crate::storage::RowId;
use crate::sync::{Alone, lock, lock_builtin};

/// Shards of the registry of ends.
const SHARDS: u64 = 64;

/// Where a waiter stands in line.
struct Place {
    /// The end it queues on.
    ending: Arc<Ending>,
    /// Its ticket there.
    ticket: u64,
    /// Whether its turn has come.
    turn: bool,
    /// Whether its waiter was overtaken at a turn already (RULES.md D851).
    lost: bool,
}

/// A waiter's seat.
struct Seat {
    /// The waiting transaction.
    waiter: TxId,
    /// The row it would change.
    row: (QualifiedName, RowId),
    /// Its place, which a hand-over moves.
    place: Mutex<Place>,
    /// The signal it sleeps on.
    signal: Condvar,
}

impl Seat {
    /// The seat gives up its place, wherever a hand-over has moved it
    /// meanwhile, and the turn passes over it. The claim of its row, if it
    /// holds it, passes to the next in line.
    fn leave(&self, claims: &Claims) {
        loop {
            let ending = Arc::clone(&lock_builtin(&self.place).ending);
            let mut queue = lock_builtin(&ending.queue);
            let place = lock_builtin(&self.place);
            if !Arc::ptr_eq(&place.ending, &ending) {
                continue;
            }
            let ticket = place.ticket;
            drop(place);
            queue.seated.retain(|&(t, _)| t != ticket);
            claims.pass_on(self, (&ending, &queue));
            queue.left.push(ticket);
            queue.settle();
            return;
        }
    }
}

/// Where an open transaction's waiters stand.
#[derive(Default)]
struct Queue {
    /// Whether it has ended.
    ended: bool,
    /// The next ticket to give.
    next: u64,
    /// The ticket whose turn it is, once it has ended.
    serving: u64,
    /// Tickets whose waiters stopped waiting or moved before their turn.
    left: Vec<u64>,
    /// The waiters seated, each by its ticket.
    seated: Vec<(u64, Arc<Seat>)>,
}

impl Queue {
    /// The waiter seated first for `row`, if any is, and whether it was
    /// overtaken already (RULES.md D851).
    fn first_for(&self, row: &(QualifiedName, RowId)) -> Option<(TxId, bool)> {
        let (_, seat) = self.seated.iter().filter(|(_, seat)| seat.row == *row).min_by_key(|&&(t, _)| t)?;
        Some((seat.waiter, lock_builtin(&seat.place).lost))
    }

    /// A ticket, the next in line.
    fn ticket(&mut self) -> u64 {
        let ticket = self.next;
        self.next = self.next.saturating_add(1);
        ticket
    }

    /// The turn passes to the next ticket.
    fn pass(&mut self) {
        self.serving = self.serving.saturating_add(1);
        self.settle();
    }

    /// The turn passes over the tickets given up, then goes to the waiter
    /// whose turn it is, waking it, if the transaction has ended and it is
    /// seated.
    fn settle(&mut self) {
        while let Some(at) = self.left.iter().position(|&t| t == self.serving) {
            self.left.swap_remove(at);
            self.serving = self.serving.saturating_add(1);
        }
        if !self.ended {
            return;
        }
        if let Some(at) = self.seated.iter().position(|&(t, _)| t == self.serving) {
            let (_, seat) = self.seated.swap_remove(at);
            lock_builtin(&seat.place).turn = true;
            seat.signal.notify_one();
        }
    }
}

/// The end of one open transaction, which the waiters for its rows queue
/// on.
#[derive(Default)]
pub(crate) struct Ending {
    queue: Mutex<Queue>,
}

impl Ending {
    /// Whether the transaction has ended.
    fn has_ended(&self) -> bool {
        lock_builtin(&self.queue).ended
    }

    /// The transaction has ended, so its first waiter goes on.
    fn end(&self) {
        let mut queue = lock_builtin(&self.queue);
        queue.ended = true;
        queue.settle();
    }

    /// `ticket` is given up before its turn, and the turn passes over it.
    fn leave(&self, ticket: u64) {
        let mut queue = lock_builtin(&self.queue);
        queue.left.push(ticket);
        queue.settle();
    }
}

/// A waiter's turn to try its write again, once the transaction it waited
/// for ended. Until it is dropped the next waiter waits.
pub(crate) struct Turn {
    /// The end it queued on.
    ending: Arc<Ending>,
    /// Its seat, whose row's claim passes on as the turn is dropped, unless
    /// its write moved it.
    seat: Arc<Seat>,
    /// The claims of rows waited for.
    claims: Arc<Claims>,
}

impl Drop for Turn {
    fn drop(&mut self) {
        let mut queue = lock_builtin(&self.ending.queue);
        self.claims.pass_on(&self.seat, (&self.ending, &queue));
        queue.pass();
    }
}

impl Turn {
    /// \[DESIGN\] RULES.md D743. The row `tx` wrote in `turn`, if it had
    /// one, now has `tx` as its writer. So the waiters behind for the same
    /// row queue on `tx`'s end, in their order and unwoken, as each would
    /// on waking to find it. One whose wait on `tx` would deadlock stays, to
    /// wake and find that itself.
    pub(crate) fn hand_over(turn: Option<&Turn>, tx: &Txn, (table, id): (&QualifiedName, RowId)) {
        let Some(turn) = turn else { return };
        let Some(next) = tx.origin.shared.ends.of(tx.id) else { return };
        let Ok(mut waits_for) = lock(&tx.origin.shared.waits_for) else { return };
        // Two queues are locked together only here and in `overtaken`, and
        // each holds `waits_for` first. So no two threads ever hold one
        // queue each while they wait for the other's.
        let mut from = lock_builtin(&turn.ending.queue);
        let mut to = lock_builtin(&next.queue);
        if to.ended {
            return;
        }
        move_line((&mut from, (&mut to, &next)), (table, id), tx.id, &mut waits_for);
        // [DESIGN] RULES.md D456. The row's claim goes to the first moved.
        let claim = to.first_for(&(table.clone(), id)).map(|(first, firm)| Claim { owner: tx.id, line: Arc::clone(&next), first, firm });
        tx.origin.shared.ends.claims.set((table, id), claim);
    }
}

/// \[DESIGN\] RULES.md D743. Moves the waiters seated in `from` for row `id`
/// of `table` to `to`, the queue of `next`. That is the end of `writer`,
/// which now writes the row. They move in their order and unwoken. One
/// whose wait on `writer` would deadlock stays, to wake and find that
/// itself.
fn move_line(
    (from, (to, next)): (&mut Queue, (&mut Queue, &Arc<Ending>)),
    (table, id): (&QualifiedName, RowId),
    writer: TxId,
    waits_for: &mut super::WaitsFor,
) {
    let moves = |seat: &Seat| seat.row.1 == id && seat.row.0 == *table && !super::locks::would_deadlock(waits_for, seat.waiter, &[writer]);
    let (mut moving, staying): (Vec<_>, Vec<_>) = std::mem::take(&mut from.seated).into_iter().partition(|(_, seat)| moves(seat));
    from.seated = staying;
    moving.sort_unstable_by_key(|&(t, _)| t);
    for (old, seat) in moving {
        from.left.push(old);
        let ticket = to.ticket();
        {
            let mut place = lock_builtin(&seat.place);
            place.ending = Arc::clone(next);
            place.ticket = ticket;
        }
        waits_for.insert(seat.waiter, vec![writer]);
        to.seated.push((ticket, seat));
    }
}

/// The open transactions, by id, in shards, each alone on its cache
/// lines. So a transaction's shard shares no line with another's (RULES.md
/// D782). Each is held with what cancels its statements, for a plan's
/// scans and a memory limit's grace to find (`txn/stop.rs`), and its end,
/// which the waiters for its rows queue on. One registry holds both, so a
/// transaction's begin and its end each take one lock of one shard
/// (RULES.md D3860). A transaction's end is made only when a waiter first
/// looks for it, as most transactions end with no waiter, and one made
/// then is the end made at its begin would have been, unused till then
/// (RULES.md D3714).
pub(super) struct Ends {
    /// The shards.
    shards: Box<[EndShard]>,
    /// The claims of rows waited for (RULES.md D456).
    claims: Arc<Claims>,
}

/// An open transaction as the registry holds it.
struct Open {
    /// What cancels its statements.
    stop: Arc<Stop>,
    /// Its end, made once looked for.
    end: Option<Arc<Ending>>,
}

/// The open transactions of one shard.
type EndMap = Xxh3Map<TxId, Open>;

/// One shard of the ends of open transactions.
type EndShard = Alone<Mutex<EndMap>>;

impl Default for Ends {
    fn default() -> Ends {
        Ends { shards: (0..SHARDS).map(|_| Alone::default()).collect(), claims: Arc::default() }
    }
}

impl Ends {
    fn shard(&self, tx: TxId) -> Option<&Mutex<EndMap>> {
        usize::try_from(tx % SHARDS).ok().and_then(|at| self.shards.get(at)).map(|shard| &shard.0)
    }

    /// `tx` began, its statements canceled by `stop`, so it is open for
    /// its waiters, its end not made yet. Its session's activity tells it
    /// open.
    pub(super) fn begin(&self, tx: TxId, stop: Arc<Stop>) {
        stop.activity().began_transaction(tx);
        if let Some(shard) = self.shard(tx) {
            lock_builtin(shard).insert(tx, Open { stop, end: None });
        }
    }

    /// `tx` ended, so its waiters go on, in turn, and its session's activity
    /// tells it ended.
    pub(super) fn end(&self, tx: TxId) {
        let open = self.shard(tx).and_then(|shard| lock_builtin(shard).remove(&tx));
        if let Some(Open { stop, end }) = open {
            stop.activity().ended_transaction(tx);
            if let Some(ending) = end {
                ending.end();
            }
        }
    }

    /// What cancels the statements of `tx`, if it is open.
    pub(super) fn stop_of(&self, tx: TxId) -> Option<Arc<Stop>> {
        self.shard(tx).and_then(|shard| lock_builtin(shard).get(&tx).map(|open| Arc::clone(&open.stop)))
    }

    /// The transactions open now, in no order.
    pub(super) fn open(&self) -> Vec<TxId> {
        self.shards.iter().flat_map(|shard| lock_builtin(&shard.0).keys().copied().collect::<Vec<_>>()).collect()
    }

    /// Whether `tx` is open, its end made or not.
    fn is_open(&self, tx: TxId) -> bool {
        self.shard(tx).is_some_and(|shard| lock_builtin(shard).contains_key(&tx))
    }

    /// The end of `tx`, if it is open, made now if no waiter looked for it
    /// before.
    fn of(&self, tx: TxId) -> Option<Arc<Ending>> {
        let shard = self.shard(tx)?;
        let mut ends = lock_builtin(shard);
        ends.get_mut(&tx).map(|open| Arc::clone(open.end.get_or_insert_with(Arc::default)))
    }
}

impl Txn {
    /// [ISO/IEC 9075:1992 §4.28] Waits for transaction `writer`, which
    /// changed the row of `row` this one would change, to end. It also
    /// waits for the waiters before it to have tried again (RULES.md D28,
    /// D29). It returns its turn, or none if `writer` had already ended. The
    /// next waiter waits until the turn is dropped, once this one has tried
    /// its write. A hand-over may move it meanwhile to the row's next writer
    /// (D743).
    ///
    /// # Errors
    ///
    /// SQLCODE -911 if locking is no-wait, waiting would deadlock, or lasts
    /// past `LOCKS.TIMEOUT_MS`. SQLCODE -920 if its statement is canceled.
    pub(crate) fn wait_for_row(&self, row: (&QualifiedName, RowId), writer: TxId) -> Result<Option<Turn>> {
        let Some(ending) = self.origin.shared.ends.of(writer) else { return Ok(None) };
        self.wait_in_line(row, (ending, writer)).map(Some)
    }

    /// \[DESIGN\] RULES.md D456. The claim of the row of `row` by another
    /// transaction's line, if there is one. This one queues behind it before
    /// it writes the row.
    pub(crate) fn claim_of(&self, row: (&QualifiedName, RowId)) -> Option<Claim> {
        let ends = &self.origin.shared.ends;
        let claim = ends.claims.of(row, self.id, |tx| ends.is_open(tx))?;
        // [DESIGN] RULES.md D851. Once the line's writer has ended, the row
        // is not kept for a first waiter not yet running, unless it was
        // overtaken once already.
        (claim.firm || !claim.line.has_ended()).then_some(claim)
    }

    /// \[DESIGN\] RULES.md D456. Waits behind the waiters of `claim`'s line
    /// for the row of `row`, for its turn as `wait_for_row` does.
    ///
    /// # Errors
    ///
    /// As `wait_for_row`'s.
    pub(crate) fn wait_behind(&self, row: (&QualifiedName, RowId), claim: &Claim) -> Result<Turn> {
        self.wait_in_line(row, (Arc::clone(&claim.line), claim.owner))
    }

    /// Waits in `ending`'s line, that of transaction `writer`, for row `id`
    /// of `table`. The row is claimed for this one if no line claims it
    /// (RULES.md D456). It waits for `writer` alone in the graph, as every
    /// waiter in a line does, and the turns before its own are not counted.
    /// A wait that counted the first waiter would keep that edge once the
    /// claim passed on, and find a cycle that is not there.
    fn wait_in_line(&self, (table, id): (&QualifiedName, RowId), (ending, writer): (Arc<Ending>, TxId)) -> Result<Turn> {
        if self.lock_wait == LockWait::NoWait {
            return Err(refused(&format!("a row of {table} is locked by another transaction; locking is no-wait")));
        }
        // The ticket first, so a transaction counted as waiting
        // (`Transactions::waiting`) already holds its place in line.
        let ticket = lock_builtin(&ending.queue).ticket();
        {
            let mut waits_for = lock(&self.origin.shared.waits_for).inspect_err(|_| ending.leave(ticket))?;
            if super::locks::would_deadlock(&waits_for, self.id, &[writer]) {
                drop(waits_for);
                ending.leave(ticket);
                return Err(deadlock(table));
            }
            waits_for.insert(self.id, vec![writer]);
        }
        let claim = Claim { owner: writer, line: Arc::clone(&ending), first: self.id, firm: false };
        self.origin.shared.ends.claims.claim((table, id), claim);
        let seat = Arc::new(Seat {
            waiter: self.id,
            row: (table.clone(), id),
            place: Mutex::new(Place { ending, ticket, turn: false, lost: false }),
            signal: Condvar::new(),
        });
        self.shown_waiting((table, writer), |began| self.queue_on(&seat, began))
    }

    /// Runs `wait`, a wait for a row of `table` that `writer` changed,
    /// given the instant it began. The transaction is shown waiting
    /// meanwhile, and for whom (RULES.md D520). The time waited is told to
    /// the client (D240), and a timeout is told as a refusal.
    ///
    /// # Errors
    ///
    /// The wait's.
    fn shown_waiting(&self, (table, writer): (&QualifiedName, TxId), wait: impl FnOnce(Instant) -> Result<Turn>) -> Result<Turn> {
        let began = Instant::now();
        self.stop.activity().waits_for_lock(format!("a row of {table}"), writer);
        let waited = wait(began).map_err(|e| if e.code == Code::Conflict { refused(&e.msg) } else { e });
        self.stop.activity().woke();
        lock(&self.origin.shared.waits_for)?.remove(&self.id);
        // [DESIGN] RULES.md D240. The time waited is told to the client.
        self.stop.served().waited(began.elapsed());
        waited
    }

    /// Waits in `seat` for its turn, looking now and then for a cancel or
    /// a timeout, which give the seat up.
    fn queue_on(&self, seat: &Arc<Seat>, began: Instant) -> Result<Turn> {
        // The seat's lock is taken before its queue's only here. That is
        // safe because no one else knows the seat until it is seated.
        let place = lock_builtin(&seat.place);
        {
            let mut queue = lock_builtin(&place.ending.queue);
            if queue.ended && queue.serving == place.ticket {
                return Ok(self.turn(&place.ending, seat));
            }
            queue.seated.push((place.ticket, Arc::clone(seat)));
        }
        self.sleep_on(place, seat, began)
    }

    /// Sleeps in `seat`, seated, with its place's lock `place` held, until
    /// its turn. It looks now and then for a cancel or a timeout, which give
    /// the seat up.
    fn sleep_on(&self, mut place: MutexGuard<'_, Place>, seat: &Arc<Seat>, began: Instant) -> Result<Turn> {
        loop {
            if place.turn {
                return Ok(self.turn(&place.ending, seat));
            }
            if let Some(e) = self.stopped_waiting(began) {
                drop(place);
                seat.leave(&self.origin.shared.ends.claims);
                return Err(e);
            }
            place = seat.signal.wait_timeout(place, super::locks::STOP_POLL).unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    /// The turn of `seat` in `ending`'s line.
    fn turn(&self, ending: &Arc<Ending>, seat: &Arc<Seat>) -> Turn {
        Turn { ending: Arc::clone(ending), seat: Arc::clone(seat), claims: Arc::clone(&self.origin.shared.ends.claims) }
    }

    /// Why a row wait begun at `began` stops before its turn, as a cancel
    /// or `LOCKS.TIMEOUT_MS` passed.
    fn stopped_waiting(&self, began: Instant) -> Option<SqlError> {
        self.stop.check_now().err().or_else(|| {
            self.stop.lock_timeout().filter(|&most| began.elapsed() >= most).map(|most| {
                SqlError::new(
                    Code::Conflict,
                    format!("a row stayed locked by another transaction past LOCKS.TIMEOUT_MS, {} ms", most.as_millis()),
                )
            })
        })
    }
}

/// A refusal of a write for `why`, which undoes its statement.
fn refused(why: &str) -> SqlError {
    SqlError::new(Code::Conflict, format!("[DESIGN] {why}, so the statement is rejected and undone [X3.135-1986 §7.3 GR3b]"))
}

/// A refusal of a wait for a row of `table` that would close a cycle.
fn deadlock(table: &QualifiedName) -> SqlError {
    refused(&format!(
        "waiting for a row of {table} would deadlock with another transaction (roll back to release this transaction's locks)"
    ))
}

#[cfg(test)]
mod tests;
