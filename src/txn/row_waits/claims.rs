//! \[DESIGN\] A row's claim by its line of waiters (RULES.md D456). Once a
//! transaction waits for a row, the row is claimed for the first waiter in
//! its line, until that waiter has written it or given up its place. A
//! writer that comes later finds the claim before it writes. It queues in
//! the same line behind the waiters already there. Once the row's writer
//! has ended and before the first waiter has woken to write, it queues only
//! if that waiter was overtaken already (RULES.md D851). So no newcomer
//! writes a row in demand ahead of a transaction waiting for it more than
//! once.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use super::{Ending, Queue, SHARDS, Seat};
use crate::catalog::QualifiedName;
use crate::hash::xxhash::{Xxh3Map, xxh3_64};
use crate::storage::RowId;
use crate::sync::lock_builtin;
use crate::txn::TxId;

/// A row's claim, with the line its waiters queue in and its first waiter.
#[derive(Clone)]
pub(crate) struct Claim {
    /// The transaction whose end the line is.
    pub(crate) owner: TxId,
    /// That end.
    pub(super) line: Arc<Ending>,
    /// The first waiter in it, whose write of the row comes next.
    pub(crate) first: TxId,
    /// Whether the first waiter was overtaken once already, so the claim
    /// holds back a newcomer even once the line's writer has ended
    /// (RULES.md D851).
    pub(crate) firm: bool,
}

/// The claims of one shard's rows, by row id, each by its table.
type Shard = Xxh3Map<RowId, Vec<(QualifiedName, Claim)>>;

/// The claims of rows in demand, by row id. They are kept in as many shards
/// as the ends of open transactions have, as a row is claimed only while
/// one of them is waited for.
pub(super) struct Claims {
    /// How many claims there are. So a write finds none without looking
    /// while no row is waited for.
    count: AtomicUsize,
    /// The shards.
    shards: Vec<Mutex<Shard>>,
}

impl Default for Claims {
    fn default() -> Claims {
        Claims { count: AtomicUsize::new(0), shards: (0..SHARDS).map(|_| Mutex::new(Xxh3Map::default())).collect() }
    }
}

impl Claims {
    /// Runs `f` on the claim of row `id` of `table`, which it may set,
    /// replace or remove.
    fn with<T>(&self, (table, id): (&QualifiedName, RowId), f: impl FnOnce(&mut Option<Claim>) -> T) -> Option<T> {
        let mut shard = lock_builtin(self.shard(id)?);
        let of_row = shard.entry(id).or_default();
        let held = of_row.iter().position(|(t, _)| t == table);
        let mut claim = held.map(|at| of_row.swap_remove(at).1);
        let had = claim.is_some();
        let done = f(&mut claim);
        match (had, claim) {
            (true, None) => {
                self.count.fetch_sub(1, Ordering::SeqCst);
            }
            (false, Some(claim)) => {
                self.count.fetch_add(1, Ordering::SeqCst);
                of_row.push((table.clone(), claim));
            }
            (true, Some(claim)) => of_row.push((table.clone(), claim)),
            (false, None) => {}
        }
        if of_row.is_empty() {
            shard.remove(&id);
        }
        Some(done)
    }

    /// The shard of the claims of rows numbered `id`.
    fn shard(&self, id: RowId) -> Option<&Mutex<Shard>> {
        self.shards.get(usize::try_from(xxh3_64(&id.to_le_bytes()) % SHARDS).ok()?)
    }

    /// A copy of the claim of row `id` of `table`, if it has one. It only
    /// looks, so it adds no entry to the shard.
    fn held(&self, (table, id): (&QualifiedName, RowId)) -> Option<Claim> {
        let shard = lock_builtin(self.shard(id)?);
        shard.get(&id)?.iter().find(|(t, _)| t == table).map(|(_, claim)| claim.clone())
    }

    /// The claim of the row of `row` that `tx` must queue behind. It is
    /// none if the row has none, or if `tx` is its first waiter or writes
    /// the row now. A claim whose first waiter has ended, as `open` tells,
    /// is dropped, unless it changed meanwhile. `open` is asked with no
    /// shard held.
    pub(super) fn of(&self, row: (&QualifiedName, RowId), tx: TxId, open: impl Fn(TxId) -> bool) -> Option<Claim> {
        if self.count.load(Ordering::SeqCst) == 0 {
            return None;
        }
        let claim = self.held(row)?;
        if !open(claim.first) {
            self.with(row, |held| {
                if held.as_ref().is_some_and(|h| h.first == claim.first && Arc::ptr_eq(&h.line, &claim.line)) {
                    *held = None;
                }
            });
            return None;
        }
        Some(claim).filter(|c| c.owner != tx && c.first != tx)
    }

    /// Claims the row of `row` by `claim`, unless it is claimed already.
    pub(super) fn claim(&self, row: (&QualifiedName, RowId), claim: Claim) {
        self.with(row, |held| {
            held.get_or_insert(claim);
        });
    }

    /// Claims the row of `row` by `claim`, or by none.
    pub(super) fn set(&self, row: (&QualifiedName, RowId), claim: Option<Claim>) {
        self.with(row, |held| *held = claim);
    }

    /// `seat`, the first waiter of its row's claim in `line`, gives up its
    /// place there. The claim passes to the next waiter seated for the row
    /// in `queue`, the line's, or ends if there is none.
    pub(super) fn pass_on(&self, seat: &Seat, (line, queue): (&Arc<Ending>, &Queue)) {
        let (table, id) = &seat.row;
        self.with((table, *id), |held| {
            let Some(claim) = held.as_ref().filter(|c| c.first == seat.waiter && Arc::ptr_eq(&c.line, line)) else { return };
            let next = queue.first_for(&seat.row);
            *held = next.map(|(first, firm)| Claim { owner: claim.owner, line: Arc::clone(line), first, firm });
        });
    }
}
