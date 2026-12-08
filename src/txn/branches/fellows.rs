//! \[EXTENSION\] (RULES.md D4250, D4251) What a range tells a fellow
//! branch that asks of a transaction while its anchor cannot be reached,
//! by the cooperative termination protocol of Bernstein, Hadzilacos and
//! Goodman, "Concurrency Control and Recovery in Database Systems"
//! (Addison-Wesley, 1987), chapter 7.
//!
//! A branch served here is noted as it opens, given its fellows as it is
//! told to prepare, and let go once it prepared or ended. Asked of a
//! transaction, the range answers that its branch is prepared, with its
//! prepare time, or committed if it was told so, or the decision its
//! branch learned as it ended, if it still holds it (`shown.rs`). A
//! branch open here and not preparing is refused: it never prepares
//! after, so the anchor, whose own branch prepares only once every other
//! has, never commits, and the asker may roll back. A branch preparing is
//! not yet answered, and a transaction it knows nothing of is answered
//! not yet decided, as its branch here may have committed and been
//! forgotten.
//!
//! The refusal is kept in memory alone and is durable all the same. A
//! branch not prepared does not outlast its writer: a crash or a
//! failover closes its link, so its coordinator's PREPARE fails and the
//! transaction rolls back. Only a prepare record keeps a branch again,
//! and a refused branch writes none.

use super::Branches;
use crate::error::{Code, Result, SqlError, SqlState};
use crate::span::wire::{Decision, Message};
use crate::sync::lock;

/// \[EXTENSION\] A branch served here not yet prepared.
#[derive(Debug, Default)]
pub(crate) struct Serving {
    /// Whether it is preparing now.
    preparing: bool,
    /// Whether a fellow's question refused it.
    refused: bool,
    /// Its transaction's ranges but the anchor, as its PREPARE named them.
    fellows: Vec<u64>,
}

impl Branches {
    /// Notes the branch `name` served here, open and not prepared.
    pub(crate) fn serve(&self, name: &[u8]) {
        if let Ok(mut serving) = lock(&self.serving) {
            serving.entry(name.to_vec()).or_default();
        }
    }

    /// Notes `fellows`, the ranges the branch `name`'s PREPARE named, or
    /// those its prepare record named of a branch kept again, which is
    /// then preparing.
    pub(crate) fn fellows(&self, name: &[u8], fellows: Vec<u64>, again: bool) {
        if let Ok(mut serving) = lock(&self.serving) {
            let noted = serving.entry(name.to_vec()).or_default();
            noted.fellows = fellows;
            noted.preparing |= again;
        }
    }

    /// The fellows of the branch `name`, which now prepares.
    ///
    /// # Errors
    ///
    /// SQLSTATE 40001 if a fellow's question refused it.
    pub(crate) fn preparing(&self, name: &[u8]) -> Result<Vec<u64>> {
        let mut serving = lock(&self.serving)?;
        let Some(noted) = serving.get_mut(name) else { return Ok(Vec::new()) };
        if noted.refused {
            return Err(SqlError::new(
                Code::Conflict,
                "[EXTENSION] RULES.md D4251: a fellow branch found this one not prepared, so its transaction rolls back",
            )
            .with_state(SqlState::SERIALIZATION_FAILURE));
        }
        noted.preparing = true;
        Ok(noted.fellows.clone())
    }

    /// Lets go of the branch `name`, kept now as prepared, or not.
    pub(crate) fn prepared_now(&self, name: &[u8]) {
        if let Ok(mut serving) = lock(&self.serving) {
            serving.remove(name);
        }
    }

    /// Lets go of the branch `name`, which rolled back before it
    /// prepared, noting it so.
    pub(crate) fn not_prepared(&self, name: &[u8]) {
        let noted = lock(&self.serving).ok().and_then(|mut serving| serving.remove(name));
        if let Some(noted) = noted {
            self.rolled_back_unprepared(name, noted.fellows);
        }
    }

    /// What this range answers a fellow asking PREPARED? of the
    /// transaction `name`, as the module's documentation says.
    pub(crate) fn asked_prepared(&self, name: &[u8]) -> Message {
        let Ok(mut serving) = lock(&self.serving) else { return Message::Decided(Decision::Undecided) };
        if let Some(noted) = serving.get_mut(name) {
            if noted.preparing {
                return Message::Decided(Decision::Undecided);
            }
            noted.refused = true;
            return Message::Refused;
        }
        // Held under the lock above, so a branch is found preparing, kept
        // or ended, never between.
        let kept = lock(&self.held).ok().and_then(|held| held.get(name).map(|b| (b.time, b.global, !b.ranges.is_empty())));
        match kept {
            // [EXTENSION] RULES.md D4304. An anchor's branch is given its
            // global timestamp as it decides, before its commit record is
            // durable, and keeps it while held in doubt, so it answers not
            // yet decided until it ends. Another branch is given one only
            // once told to commit, after the anchor's record is durable.
            Some((_, Some(_), true)) => Message::Decided(Decision::Undecided),
            Some((_, Some(global), false)) => Message::Decided(Decision::Committed(global)),
            Some((time, None, _)) => Message::Prepared(time),
            None => Message::Decided(self.learned_last(name).unwrap_or(Decision::Undecided)),
        }
    }

    /// \[EXTENSION\] Whether the branch `name` learned the decision its
    /// anchor keeps, asked LEARNED? (RULES.md D4299). It did if it is
    /// remembered ended committed. One not remembered did if `open`, the
    /// database opened and writing with its branches kept again, and it is
    /// neither served, kept, nor left by the last log read to keep again:
    /// the anchor committed only once every branch prepared, and keeps the
    /// decision, so no one rolled the branch back and it ended committed.
    /// A database not so open may not yet have kept its branches again,
    /// so it says nothing of one it does not remember.
    pub(crate) fn learned_here(&self, name: &[u8], open: bool) -> bool {
        match self.learned_last(name) {
            Some(Decision::Committed(_)) => return true,
            Some(_) => return false,
            None if !open => return false,
            None => {}
        }
        let served = lock(&self.serving).map_or(true, |serving| serving.contains_key(name));
        let kept = lock(&self.held).map_or(true, |held| held.contains_key(name));
        !(served || kept || self.pending_again(name))
    }

    /// The fellows of the branch `name` kept here, those its anchor
    /// cannot tell it its decision are asked.
    pub(crate) fn fellows_of(&self, name: &[u8]) -> Vec<u64> {
        lock(&self.held).ok().and_then(|held| held.get(name).map(|b| b.fellows.clone())).unwrap_or_default()
    }

    /// The branches served here, open or refused, for the views: each
    /// name, whether refused, and its fellows.
    pub(crate) fn serving_now(&self) -> Vec<(Vec<u8>, bool, Vec<u64>)> {
        lock(&self.serving)
            .map_or_else(|_| Vec::new(), |serving| serving.iter().map(|(name, s)| (name.clone(), s.refused, s.fellows.clone())).collect())
    }
}
