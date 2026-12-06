//! \[DESIGN\] The service a session's call was admitted under (RULES.md
//! D57, D1413). A call is admitted as it begins, refused if its session is
//! of an earlier service. What it changes outside a transaction is made
//! later, on the definitions current then, and a database deposed may be
//! opened again in place meanwhile. Its state is then the one it was
//! before it was first opened from its files, with no log and holding no
//! change, until its files are opened again into it. A change made on it
//! would be logged nowhere, and a change made once a later service serves
//! would be logged by that service, which never admitted it. So the call
//! records on its thread the service it was admitted under, and each such
//! change is refused, as a connection lost, unless the database is in that
//! service still and is not being opened again. A transaction's changes
//! need no record, as its records and its commit go to the log of the
//! state it began in, and no statement takes the state of a database
//! being opened again, which holds no log, but the opening's own
//! (RULES.md D3827).

use std::cell::Cell;
use std::sync::Arc;

use super::{Database, State};
use crate::error::Result;

/// A database, by the address of what its handles share, and the service
/// a call on this thread was admitted under.
type Binding = (usize, u64);

std::thread_local! {
    /// The binding of the session's call this thread runs, if it runs one.
    static ADMITTED: Cell<Option<Binding>> = const { Cell::new(None) };
    /// The database whose files this thread opens again in place, by its
    /// address, while `open_managed` runs on it.
    static OPENS: Cell<Option<usize>> = const { Cell::new(None) };
}

/// This thread's mark of opening a database's files (`Database::opens_here`).
/// Dropped, it gives the thread back the mark it had before.
pub(in crate::db) struct OpensHere {
    before: Option<usize>,
}

impl Drop for OpensHere {
    fn drop(&mut self) {
        OPENS.with(|opens| opens.set(self.before));
    }
}

/// A call's binding to its service, kept on its thread while it runs.
/// Dropped, it gives the thread back the binding it had before, of a call
/// it runs within.
pub(in crate::db) struct Admitted {
    before: Option<Binding>,
}

impl Drop for Admitted {
    fn drop(&mut self) {
        ADMITTED.with(|admitted| admitted.set(self.before));
    }
}

impl Database {
    /// The address that tells this database's handles from another's.
    fn address(&self) -> usize {
        Arc::as_ptr(&self.0).addr()
    }

    /// Binds what this thread changes of this database, while the binding
    /// lasts, to `service`, the service its call was admitted under.
    pub(in crate::db) fn admit(&self, service: u64) -> Admitted {
        Admitted { before: ADMITTED.with(|admitted| admitted.replace(Some((self.address(), service)))) }
    }

    /// \[EXTENSION\] Clears this thread's binding while the binding
    /// returned lasts, for the database's own work a call begins that ends
    /// the service the call was admitted under, as making the database a
    /// group of one in place does (RULES.md D2931). Its changes are the
    /// database's own then, as a reopen's are, and refused by nothing.
    pub(in crate::db) fn unadmitted() -> Admitted {
        Admitted { before: ADMITTED.with(|admitted| admitted.replace(None)) }
    }

    /// \[DESIGN\] Refuses a change of a call admitted under a service the
    /// database is no longer in, or while it is being opened again (RULES.md
    /// D57, D1413), as `Session::check_service` refuses a statement as it
    /// begins. A change made outside any session's call, as the host
    /// program's or the reopen's own, is not refused. It is asked under the
    /// turn to change the definitions, which the service changes under too.
    ///
    /// # Errors
    ///
    /// SQLCODE -919, with SQLSTATE 08006 if the database was opened again
    /// since the call began, or 08T02 while it is being opened again.
    pub(in crate::db) fn refuse_unadmitted(&self) -> Result<()> {
        let Some((address, service)) = ADMITTED.with(Cell::get) else { return Ok(()) };
        if address != self.address() {
            return Ok(());
        }
        self.refuse_earlier(service)?;
        self.refuse_while_reopening()
    }

    /// The current snapshot, for a change a call writes to its log outside
    /// a transaction and outside a change of the definitions, refused as
    /// `refuse_unadmitted` refuses one. The service is asked after the
    /// snapshot is taken. A reopen moves the service before it publishes
    /// its state, so a snapshot of a later service is never taken for a
    /// call admitted under an earlier one.
    ///
    /// # Errors
    ///
    /// As `snapshot` and `refuse_unadmitted`.
    pub(in crate::db) fn admitted_snapshot(&self) -> Result<Arc<State>> {
        #[cfg(feature = "test-hooks")]
        paused();
        let snapshot = self.snapshot()?;
        self.refuse_unadmitted()?;
        Ok(snapshot)
    }

    /// Marks this thread, while the mark lasts, as the one opening this
    /// database's files, so the sessions its opening runs, as of the
    /// indexes it settles, are served while it is being opened again
    /// (`refuse_unopened`).
    pub(in crate::db) fn opens_here(&self) -> OpensHere {
        OpensHere { before: OPENS.with(|opens| opens.replace(Some(self.address()))) }
    }

    /// \[DESIGN\] Refuses a statement of a session while the database is
    /// being opened again in place (RULES.md D57, D1413, D3827), unless this
    /// thread is the one opening its files. Until its log is opened again
    /// into it its state holds no log, so a commit made on it would be
    /// told done and kept nowhere, and lost as the database is next
    /// recovered.
    ///
    /// # Errors
    ///
    /// SQLCODE -919 (SQLSTATE 08T02) while it is being opened again.
    pub(in crate::db) fn refuse_unopened(&self) -> Result<()> {
        if OPENS.with(Cell::get) == Some(self.address()) {
            return Ok(());
        }
        self.refuse_while_reopening()
    }

    /// \[DESIGN\] Runs `pause` on this thread as its next statement takes
    /// the state it runs against, after its service is first asked (RULES.md
    /// D3827). So a test holds a statement of a session there while its
    /// database is opened again in place.
    #[cfg(feature = "test-hooks")]
    pub fn pause_next_statement(pause: Box<dyn FnOnce()>) {
        STATEMENT_PAUSE.with(|slot| slot.replace(Some(pause)));
    }

    /// Runs what this thread's next statement was given to run as it takes
    /// its state, if any (`pause_next_statement`).
    #[cfg(feature = "test-hooks")]
    pub(in crate::db) fn statement_paused() {
        if let Some(pause) = STATEMENT_PAUSE.with(std::cell::RefCell::take) {
            pause();
        }
    }

    /// \[DESIGN\] Runs `pause` on this thread as its next change outside a
    /// transaction begins, before it waits for its turn (RULES.md D1413).
    /// So a test holds a statement there, admitted, while its database is
    /// deposed and opened again in place.
    #[cfg(feature = "test-hooks")]
    pub fn pause_next_change(pause: Box<dyn FnOnce()>) {
        PAUSE.with(|slot| slot.replace(Some(pause)));
    }
}

#[cfg(feature = "test-hooks")]
std::thread_local! {
    /// What this thread's next change runs first (`pause_next_change`).
    static PAUSE: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
}

/// Runs what this thread's next change was given to run first, if any.
#[cfg(feature = "test-hooks")]
pub(super) fn paused() {
    if let Some(pause) = PAUSE.with(std::cell::RefCell::take) {
        pause();
    }
}

#[cfg(feature = "test-hooks")]
std::thread_local! {
    /// What this thread's next statement runs as it takes its state
    /// (`pause_next_statement`).
    static STATEMENT_PAUSE: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
}
