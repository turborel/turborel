//! \[DESIGN\] A frame sent to a member, queued for its link, shared and not
//! copied, as `net/queue.rs` tells (RULES.md D3302, D3303).

use std::sync::{Arc, PoisonError};

use turborel::db::Database;
use turborel::diagnostics::{Event, ReplicaChange};
use turborel::error::Result;
use turborel_replication::ReplicaId;

use super::{Queued, TcpTransport, queue, refused};

impl TcpTransport {
    /// \[DESIGN\] Queues `frame` for the link to `to`. One dropped past the
    /// queue's bound is told as the link starts dropping, and then at most
    /// once in a while with the count since. A frame to this replica itself
    /// is put in its inbox.
    pub(super) fn queued(&self, to: ReplicaId, frame: &Arc<[u8]>) -> Result<()> {
        if to == self.me {
            self.inbox.push(to, frame.to_vec());
            if let Some(asker) = self.asker.get() {
                asker.ask();
            }
            return Ok(());
        }
        let (queue, bound) = {
            let mut linked = self.linked.lock().unwrap_or_else(PoisonError::into_inner);
            linked.let_go();
            let queue = linked.queues.get(&to).ok_or_else(|| refused(&format!("replica {} is no member of the group", to.0)))?;
            (Arc::clone(queue), self.sends.bound())
        };
        if let Queued::Dropped { told: Some(dropped) } = queue.push(Arc::clone(frame), bound) {
            self.tell_dropping(to, bound, dropped);
        }
        Ok(())
    }

    /// \[DESIGN\] Tells that the link to `to` dropped `dropped` frames past
    /// its bound of `bound` bytes since it last told, once the transport
    /// serves (RULES.md D3303).
    fn tell_dropping(&self, to: ReplicaId, bound: usize, dropped: u64) {
        let Some((_, db)) = self.serving.get() else { return };
        let bound = u64::try_from(bound).unwrap_or(u64::MAX);
        db.tell(&Event::Replica { change: ReplicaChange::SendsDropped { member: to.0, bound, dropped } });
    }

    /// \[DESIGN\] Counts what its links hold in `db`'s memory budget, and
    /// bounds it as `bound_links` does (RULES.md D3303, D3304, D3921).
    ///
    /// # Errors
    ///
    /// SQLCODE -918 if the budget is already past its limit.
    pub(super) fn counted_in(&self, db: &Database) -> Result<()> {
        let budget = db.memory_budget()?;
        self.sends.count_in(&budget)?;
        self.taken.count_in(&budget, queue::TAKEN_RESERVATION)?;
        self.parts.count_in(&budget)?;
        self.bound_links(db);
        Ok(())
    }

    /// \[DESIGN\] Bounds what its links hold by `db`'s
    /// REPLICATION.LINK_BYTES (RULES.md D3921): each link's frames waiting
    /// and a part's message read in pieces, and the inbox to what the
    /// links to the other members hold together, as what arrives between
    /// two turns of its driver is what they sent.
    pub(super) fn bound_links(&self, db: &Database) {
        let bytes = crate::replication::link_bytes(db);
        self.sends.bound_links(bytes);
        self.parts.bound_links(bytes);
        let others = self.linked.lock().unwrap_or_else(PoisonError::into_inner).members.len().saturating_sub(1);
        self.inbox.bound_to(bytes.saturating_mul(others.max(1)));
    }
}

#[cfg(test)]
mod tests;
