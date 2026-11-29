//! \[DESIGN\] A waiter overtaken at its turn (RULES.md D851). Once a row's
//! writer ends, the row is not kept for its first waiter while that waiter
//! is still to be woken and run. A transaction that is running and comes to
//! the row writes it at once. The first waiter wakes to find that writer.
//! It queues first in the new writer's line, and the waiters behind it for
//! the row move there with it, in their order and unwoken. It claims the
//! row firmly. A firm claim holds back every newcomer as a claim of D456
//! does, so a waiter is overtaken at most once.

use std::sync::Arc;

use super::{Claim, Turn, deadlock, move_line};
use crate::catalog::QualifiedName;
use crate::error::Result;
use crate::storage::RowId;
use crate::sync::{lock, lock_builtin};
use crate::txn::{TxId, Txn};

impl Txn {
    /// \[DESIGN\] RULES.md D851. In its `turn` for row `id` of `table`, this
    /// transaction found `writer` writing the row ahead of it. It queues
    /// first in `writer`'s line, with the waiters behind it for the row. Its
    /// claim of the row is firm, and it waits for its turn there. It returns
    /// none if `writer` has ended meanwhile, so the row is looked at again.
    ///
    /// # Errors
    ///
    /// As `wait_for_row`'s.
    pub(crate) fn overtaken(&self, turn: Turn, (table, id): (&QualifiedName, RowId), writer: TxId) -> Result<Option<Turn>> {
        let Some(next) = self.origin.shared.ends.of(writer) else { return Ok(None) };
        let seat = Arc::clone(&turn.seat);
        {
            let mut waits_for = lock(&self.origin.shared.waits_for)?;
            if super::super::locks::would_deadlock(&waits_for, self.id, &[writer]) {
                return Err(deadlock(table));
            }
            // Held under `waits_for`, as in `Turn::hand_over`, so the two
            // queues are never locked in the other order at once.
            let mut from = lock_builtin(&turn.ending.queue);
            let mut to = lock_builtin(&next.queue);
            if to.ended {
                return Ok(None);
            }
            let ticket = to.ticket();
            {
                let mut place = lock_builtin(&seat.place);
                place.ending = Arc::clone(&next);
                place.ticket = ticket;
                place.turn = false;
                place.lost = true;
            }
            to.seated.push((ticket, Arc::clone(&seat)));
            waits_for.insert(self.id, vec![writer]);
            move_line((&mut from, (&mut to, &next)), (table, id), writer, &mut waits_for);
            let claim = Claim { owner: writer, line: Arc::clone(&next), first: self.id, firm: true };
            self.origin.shared.ends.claims.set((table, id), Some(claim));
        }
        // The turn in the old line passes on, since the seat is no longer there.
        drop(turn);
        self.shown_waiting((table, writer), |began| self.sleep_on(lock_builtin(&seat.place), &seat, began)).map(Some)
    }
}
