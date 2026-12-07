//! \[EXTENSION\] A definition of a spanning database run on every range of
//! it (RULES.md D3786). Every range holds the whole catalog, so a
//! statement that changes definitions, grants, users or the database's
//! settings, run on one node, is run by its transaction's branch on every
//! other range of the chain, with the session's default schema and the
//! span tags its tables took here. Each branch answers with the ranges
//! next to its own, so the node reaches every range of the chain from its
//! own bounds, and with its peer, so a range made new that a hand-off
//! moves keys to is reached as it joins the chain (RULES.md D4242). The transaction's end commits the definitions on every
//! range at once, or on none (RULES.md D3776, D3780). A branch changes
//! definitions or rows, not both, as one kept again after a crash makes
//! its rows before its definitions are published.

use std::collections::BTreeSet;
use std::sync::Arc;

use super::mixing;
use crate::ast::{SqlStatement, UserStatement};
use crate::db::{Completion, Session, State};
use crate::error::Result;
use crate::span::branches::{Batch, Spanned};
use crate::span::wire::{Define, Message};

/// \[EXTENSION\] Whether `stmt` changes what every range of a spanning
/// database holds alike: its definitions, its privileges, its users and
/// roles, its indexes, or its own settings (RULES.md D3786). A statement
/// of a range's own or of its node's, such as a backup, a copy or a
/// change of its ranges or its replica group, runs where it is run.
pub(in crate::db) fn spreads(stmt: &SqlStatement) -> bool {
    if let SqlStatement::User(user) = stmt {
        matches!(
            user,
            UserStatement::Create { .. }
                | UserStatement::Alter { .. }
                | UserStatement::SignIn { .. }
                | UserStatement::RoleCreator { .. }
                | UserStatement::Protected { .. }
                | UserStatement::Properties { .. }
                | UserStatement::Cutoff { .. }
                | UserStatement::StatementLog { .. }
                | UserStatement::Drop { .. }
        )
    } else {
        matches!(
            stmt,
            SqlStatement::Schema { .. }
                | SqlStatement::AlterTable { .. }
                | SqlStatement::Drop { .. }
                | SqlStatement::Index(_)
                | SqlStatement::SetDatabase { .. }
        )
    }
}

impl Session {
    /// \[EXTENSION\] Runs a statement, written `sql`, by `run` in a
    /// database `st`, and if it `spreads`, on every other range of its
    /// chain as well (`spread_definition`). If a range refuses it, the
    /// definitions it staged here are canceled and what it did on each
    /// range undone, so it fails whole.
    ///
    /// # Errors
    ///
    /// As `run`, or as `spread_definition`.
    pub(in crate::db) fn spreading(
        &self,
        (spreads, sql, st): (bool, &str, &Arc<State>),
        run: impl FnOnce() -> Result<Completion>,
    ) -> Result<Completion> {
        if !spreads {
            return run();
        }
        let staged = self.staged_count();
        let held = || self.inner.borrow().tx.as_ref().map_or(0, |tx| tx.changes_held());
        let before = held();
        let done = run()?;
        // The rows it changed are carried by its definitions (RULES.md D3780).
        let rows = held().saturating_sub(before);
        if let Some(defined) = self.inner.borrow_mut().staged.as_mut() {
            defined.carry(rows);
        }
        let Err(refused) = self.spread_definition(st, sql) else { return Ok(done) };
        let tx = self.inner.borrow().tx.clone();
        if let Some(tx) = tx {
            let cancelled = if self.staged_count() > staged { self.cancel_definitions(&tx, staged) } else { Ok(()) };
            tx.undo_spanned().and(cancelled)?;
        }
        Err(refused)
    }

    /// How many changes of definitions the session's transaction staged.
    pub(in crate::db) fn staged_count(&self) -> usize {
        self.inner.borrow().staged.as_ref().map_or(0, crate::db::Staged::len)
    }

    /// \[EXTENSION\] Runs `sql`, a definition this session ran here in a
    /// database `st` that spans ranges, on every other range of its
    /// chain, through its transaction's branches (RULES.md D3786). A
    /// database told no bounds spans none, and a branch's own session
    /// sends nothing on, as its transaction keeps no branches.
    ///
    /// # Errors
    ///
    /// SQLSTATE 25007 if a branch of the transaction wrote rows. SQLCODE
    /// -919 if a range's writer cannot be reached. The error a branch
    /// refused the definition with.
    pub(in crate::db) fn spread_definition(&self, st: &Arc<State>, sql: &str) -> Result<()> {
        let ranging = st.jobs.ranging();
        let Some(own) = ranging.bounds().filter(|_| ranging.spans()) else { return Ok(()) };
        let chain = (own.range, [own.below, own.above, own.peer]);
        let tx = self.inner.borrow().tx.clone();
        let Some(tx) = tx else { return self.spread_alone(st, sql, chain) };
        let seen = self.definitions(Arc::clone(st))?;
        // The tags of the tables it made, and of any made before in the
        // transaction, which the branches take again alike.
        let tables = seen.catalog.tables();
        let made = tables.iter().filter(|t| t.span != 0 && st.catalog.table(&t.name).is_none_or(|p| p.span != t.span));
        let tags: Vec<_> = made.map(|t| (t.name.clone(), t.span)).collect();
        // Made again here, as it may be at the commit, they take the same.
        ranging.give(tags.clone());
        let define = Message::Define(Define { sql: sql.to_owned(), schema: self.schema.borrow().clone(), tags, alone: false });
        tx.spanned(|spanned| spanned.as_mut().map_or(Ok(()), |spanned| defined_on_chain(spanned, chain, &define)))?
    }

    /// \[EXTENSION\] `spread_definition` of a statement that ran outside a
    /// transaction, as an index's or a user's does: each range runs it in
    /// a branch opened for it alone, which then ends. It is done on each
    /// range as it runs there, so one refused leaves it on those before.
    fn spread_alone(&self, st: &Arc<State>, sql: &str, chain: (u64, [u64; 3])) -> Result<()> {
        let Some(ranger) = st.jobs.ranging().get() else { return Ok(()) };
        let mut spanned = Spanned::new(ranger, self.open_template(), (st.types.clone(), Batch::of(&st.settings)));
        let define = Message::Define(Define { sql: sql.to_owned(), schema: self.schema.borrow().clone(), tags: Vec::new(), alone: true });
        let defined = defined_on_chain(&mut spanned, chain, &define);
        let types = spanned.types.clone();
        let ended = spanned.branches.values().map(|branch| branch.ask(&Message::Abort, &types).map(drop)).fold(Ok(()), Result::and);
        defined.and(ended)
    }
}

/// Sends `define` to the branch of `spanned` on each range of the chain
/// but `own`, found from `own`'s neighbours and peer `first` and then from
/// those each branch answers with.
fn defined_on_chain(spanned: &mut Spanned, (own, first): (u64, [u64; 3]), define: &Message) -> Result<()> {
    if spanned.branches.values().any(|b| b.wrote) {
        return Err(mixing());
    }
    let types = spanned.types.clone();
    let mut seen = BTreeSet::from([0, own]);
    let mut next = first.to_vec();
    while let Some(range) = next.pop() {
        if !seen.insert(range) {
            continue;
        }
        let branch = spanned.branch(range)?;
        branch.mark()?;
        if let Message::Defined(lower, higher, peer) = branch.ask(define, &types)?.last {
            next.extend([lower, higher, peer]);
        }
    }
    Ok(())
}
