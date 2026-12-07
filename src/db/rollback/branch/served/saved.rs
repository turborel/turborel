//! \[EXTENSION\] (RULES.md D3775) A branch's savepoints, which are its
//! transaction's. The asking node tells a branch the savepoints of the
//! transaction before it next sends the branch work, so each is taken on
//! the branch where it falls among the branch's changes, and a branch
//! never sent work since a savepoint holds it with no change after it.
//! ROLLBACK TO goes back to the branch's own savepoint of the same id.

use crate::db::Session;
use crate::error::Result;

/// The savepoints a branch took: the id the asking node gave each, and
/// the branch's own, oldest first.
#[derive(Default)]
pub(in crate::db::rollback::branch) struct Saved(Vec<(u64, u64)>);

impl Session {
    /// Takes the savepoints of `ids` the branch has not, and releases those
    /// it has that `ids` does not list.
    pub(super) fn branch_savepoints(&self, ids: &[u64], saved: &mut Saved) -> Result<()> {
        let call = self.enter()?;
        let tx = self.ensure_transaction(call.state());
        // Those a failed statement's undo canceled are gone.
        saved.0.retain(|(given, own)| {
            let kept = ids.contains(given) && tx.has_savepoint(*own);
            if !kept {
                tx.forget_savepoint(*own);
            }
            kept
        });
        for id in ids {
            if !saved.0.iter().any(|(given, _)| given == id) {
                saved.0.push((*id, tx.savepoint()?));
            }
        }
        Ok(())
    }

    /// Undoes what the branch did since its savepoint `id`, keeping it and
    /// releasing those after it. A savepoint it has not is one it did
    /// nothing since.
    pub(super) fn branch_rollback_to(&self, id: u64, saved: &mut Saved) -> Result<()> {
        let call = self.enter()?;
        let tx = self.ensure_transaction(call.state());
        let Some(at) = saved.0.iter().position(|(given, _)| *given == id) else { return Ok(()) };
        for (_, own) in saved.0.drain(at.saturating_add(1)..) {
            tx.forget_savepoint(own);
        }
        let own = saved.0.get(at).map_or(0, |(_, own)| *own);
        if !tx.has_savepoint(own) {
            return Ok(());
        }
        call.state().undo_to_savepoint(&tx, own)
    }
}
