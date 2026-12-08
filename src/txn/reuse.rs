//! \[DESIGN\] A session's transactions made in one object (RULES.md D3714).
//! A transaction that ended is told to every registry as its drop would
//! tell them, its bookkeeping emptied, and kept retired by its session
//! while nothing else holds it. The session's next transaction is made in
//! it (`Origin::begin_into`), with the room its lists already hold. So a
//! statement that runs alone in its transaction makes and frees no object
//! for it. A transaction is retired only once its session's call holds it
//! alone, so no other holder ever sees one object as two transactions,
//! and its registries hear of its end when its drop would have told them.

use std::sync::{Arc, OnceLock, PoisonError};

use super::begin::Origin;
use super::savepoints::Savepoints;
use super::undo::UndoLog;
use super::{TxState, Txn};

/// What a session's transactions begin from. That is the origin it keeps
/// (RULES.md D844) and the transaction it keeps to make the next in.
#[derive(Default)]
pub(crate) struct Begins {
    /// The origin, while its snapshots give the same (`State::origin`).
    pub(crate) origin: Option<Arc<Origin>>,
    /// Its last transaction, ended, until its call holds it alone, and
    /// then retired.
    pub(crate) spare: Option<Arc<Txn>>,
    /// \[EXTENSION\] How its next transaction takes its place in its
    /// range's bounds lock (RULES.md D3789).
    pub(crate) bounded: crate::span::gate::Bounded,
}

impl Begins {
    /// Keeps `tx`, which ended, to make the next transaction in once it is
    /// retired. One kept before and never retired is dropped, as it would
    /// have been.
    pub(crate) fn park(&mut self, tx: Arc<Txn>) {
        self.spare = Some(tx);
    }

    /// Retires the transaction kept, if nothing else holds it now and its
    /// bookkeeping was not left half changed by a panic. Else it is let go,
    /// and its drop tells its end when its last holder lets it go.
    pub(crate) fn settle(&mut self) {
        let Some(tx) = self.spare.as_mut() else { return };
        match Arc::get_mut(tx).filter(|alone| !alone.state.is_poisoned()) {
            Some(alone) => alone.retire(),
            None => self.spare = None,
        }
    }
}

impl Txn {
    /// Tells its end to every registry as its drop would, and empties its
    /// bookkeeping, so the transaction made in it next begins as a new one
    /// does.
    fn retire(&mut self) {
        if self.retired {
            return;
        }
        self.unregister();
        self.state.get_mut().unwrap_or_else(PoisonError::into_inner).clear();
        self.pending = OnceLock::new();
        self.retired = true;
    }
}

impl TxState {
    /// Every field as `TxState::default` makes it, but the room its lists
    /// hold. Its fields are named whole, so one added is not left as it
    /// was.
    fn clear(&mut self) {
        let TxState {
            undo,
            joined,
            statement_start,
            statement_savepoints,
            held,
            escrowed,
            logged,
            pinned,
            statement_from,
            marks_from,
            savepoints,
            wrote,
            written,
            doomed,
            abandoned,
            aborted,
            unrecoverable,
            first_write_external,
            forced,
            alone,
            kept_rows,
            global,
            spanned,
            bounded,
        } = self;
        (*undo, *savepoints) = (UndoLog::default(), Savepoints::default());
        joined.clear();
        statement_savepoints.clear();
        held.clear();
        escrowed.clear();
        pinned.clear();
        marks_from.clear();
        written.clear();
        alone.clear();
        kept_rows.clear();
        (*statement_start, *abandoned, *global, *logged, *wrote, *forced) = (0, 0, 0, false, false, false);
        (*statement_from, *doomed, *unrecoverable, *first_write_external, *spanned) = (None, None, None, None, None);
        (*bounded, *aborted) = (None, None);
    }
}
