//! \[DESIGN\] The current snapshot of a database's definitions, as a
//! statement takes it (RULES.md D780). The snapshot is published under a
//! lock and counted. Each session keeps its own copy of the last one it
//! took, with that count, and takes it again only once the count has
//! moved. A statement then reads one shared word, written only as the
//! definitions change. It writes no cache line another session's statement
//! writes, neither the lock's count of readers nor the shared snapshot's
//! count of references.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::{Database, State};
use crate::error::{Code, Result, fail};
use crate::sync::{read, write};

/// A session's own copy of a snapshot, and the count of the snapshots
/// published when it was taken.
pub(in crate::db) type Own = Option<(u64, Arc<State>)>;

impl Database {
    /// The current snapshot of the definitions, for one statement or
    /// cursor.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed or a thread panicked
    /// publishing one. SQLSTATE 38T11 if a host plug-in stopped the node.
    pub(crate) fn snapshot(&self) -> Result<Arc<State>> {
        crate::db::hosted::running(self.snapshot_unstopped()?)
    }

    /// \[EXTENSION\] Whether a table named `ident`, in any schema, holds a
    /// row, as a node of a cluster asks before sign-in whether its range
    /// keeps the bounds the ranges client gives it (RULES.md D3619).
    ///
    /// Each such table is read by its schema's owner, for its first row,
    /// as a statistic of its rows may not be kept where its pages are.
    ///
    /// # Errors
    ///
    /// As `snapshot`'s, or as a table's read fails.
    pub fn holds_rows_named(&self, ident: &str) -> Result<bool> {
        let state = self.snapshot()?;
        let quoted = |name: &str| format!("\"{}\"", name.replace('"', "\"\""));
        for table in state.catalog().tables().iter().filter(|table| table.name.ident == ident) {
            let (schema, name) = (&table.name.auth, &table.name.ident);
            let owner = crate::catalog::owner_of(state.catalog(), schema);
            let sql = format!("SELECT 1 FROM {}.{} FETCH FIRST 1 ROW ONLY", quoted(schema), quoted(name));
            if self.session(owner).open_cursor(&sql)?.fetch()?.is_some() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// `snapshot`, whether or not a host plug-in stopped the node.
    pub(crate) fn snapshot_unstopped(&self) -> Result<Arc<State>> {
        self.refuse_closed()?;
        Ok(Arc::clone(&*read(&self.0.current)?))
    }

    /// `snapshot`, of a session whose own copy is `own`. It is that copy if
    /// no snapshot was published since it was taken, or else a copy of the
    /// current one, kept in its place. The count is read before the
    /// snapshot, and moved after one is published, so a copy is never
    /// counted newer than it is.
    pub(in crate::db) fn snapshot_for(&self, own: &mut Own) -> Result<Arc<State>> {
        self.refuse_closed()?;
        let count = self.0.publications.load(Ordering::Acquire);
        if let Some((taken, st)) = own.as_ref()
            && *taken == count
        {
            return crate::db::hosted::running(Arc::clone(st));
        }
        let copy = Arc::new(State::clone(&**read(&self.0.current)?));
        *own = Some((count, Arc::clone(&copy)));
        crate::db::hosted::running(copy)
    }

    /// \[DESIGN\] How many snapshots have been published. Every change of
    /// the definitions moves it, and so does every change of the users. So
    /// what was read of a snapshot taken at this count holds while it stays.
    pub fn publications(&self) -> u64 {
        self.0.publications.load(Ordering::Acquire)
    }

    /// Publishes `state` as the current snapshot, and counts it. The
    /// objects of an extension it drops are retired then from the
    /// registries that hold them weakly, whatever older snapshot a session
    /// keeps.
    pub(in crate::db) fn publish(&self, state: State) -> Result<()> {
        let state = Arc::new(state);
        self.0.statement_logs.store(state.users.any_statement_log(), Ordering::Release);
        let before = {
            let mut current = write(&self.0.current)?;
            let before = std::mem::replace(&mut *current, Arc::clone(&state));
            self.0.publications.fetch_add(1, Ordering::AcqRel);
            before
        };
        before.retire_dropped(&state);
        Ok(())
    }

    /// \[EXTENSION\] Whether any user's log of statements is on, as the
    /// snapshot published last says: the one word a statement reads of it
    /// while none is (RULES.md D2983).
    pub(in crate::db) fn logs_any_statements(&self) -> bool {
        self.0.statement_logs.load(Ordering::Acquire)
    }

    /// \[DESIGN\] Whether `st`, a snapshot a call took, would be taken now
    /// as `snapshot` takes one, the database not closed and the node not
    /// stopped by a host plug-in. A transaction's end asks it of its call's
    /// snapshot, so it reads no lock and writes no count every session
    /// shares (RULES.md D3713).
    pub(in crate::db) fn serves(&self, st: &State) -> bool {
        !self.0.closed.load(Ordering::Acquire) && !st.extension_host.stop.tripped()
    }

    /// SQLCODE -910 if it is closed.
    fn refuse_closed(&self) -> Result<()> {
        if self.0.closed.load(Ordering::Acquire) {
            return fail(Code::Api, "[DESIGN] the database is closed");
        }
        Ok(())
    }
}
