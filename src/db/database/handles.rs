//! \[DESIGN\] A database's handles (RULES.md D55). The program's handles,
//! its sessions' among them, are counted apart from those the database's
//! own jobs hold while they work, and from those that do not keep it open.
//! As the program's last handle is dropped, every job's thread is stopped
//! and joined in that drop. So no job's thread drops the database last. It
//! goes as the program's drop returns, which closes its files and gives up
//! its directory's lock.

use std::fmt;
use std::sync::{Arc, Weak};

use super::{Database, Shared};
use crate::diagnostics::{Diagnostics, Event};

/// What the program's handles share. The database is kept open while one
/// is held, and its jobs are stopped as the last goes.
pub(in crate::db) struct Program {
    shared: Arc<Shared>,
}

impl Program {
    /// The program's first handle to the database `make` makes, given what
    /// its handles will share.
    pub(super) fn over(make: impl FnOnce(Weak<Program>) -> Shared) -> Database {
        let program = Arc::new_cyclic(|me| Program { shared: Arc::new(make(Weak::clone(me))) });
        Database(Arc::clone(&program.shared), Some(program))
    }
}

/// The program's last handle dropped. Every job's thread is stopped and
/// joined here, and a job's work in progress waited for, before the
/// database the program held goes. A job's handle is not the program's, so
/// this never runs on a job's thread, which could not join itself.
impl Drop for Program {
    fn drop(&mut self) {
        Database(Arc::clone(&self.shared), None).background_closing();
    }
}

/// A handle to a database that does not keep it open. A thread of the
/// database's own holds one (`threads.rs`), and so does the sink
/// `Database::events` gives.
#[derive(Clone)]
pub(crate) struct WeakDatabase(Weak<Shared>);

impl WeakDatabase {
    /// The database, while the program holds a handle to it. The handle is
    /// the database's own, which keeps it from going while it is held but
    /// is not counted as the program's.
    pub(crate) fn upgrade(&self) -> Option<Database> {
        let shared = self.0.upgrade()?;
        // The program's last handle is gone or going. Its drop joins the
        // jobs, and keeps the database until it has.
        if shared.program.strong_count() == 0 {
            return None;
        }
        Some(Database(shared, None))
    }
}

/// \[DESIGN\] The sink `Database::events` gives. It tells while the
/// database is open anywhere, whether or not the program's last handle is
/// gone, so what a job meets while that drop waits for it is told too.
struct Forward(WeakDatabase);

impl Diagnostics for Forward {
    fn event(&self, event: &Event) {
        if let Some(shared) = self.0.0.upgrade() {
            Database(shared, None).emit(event);
        }
    }
}

/// A handle shows whether it is one of the program's, which keep the
/// database open, or the database's own.
impl fmt::Debug for Database {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Database").field("program", &self.1.is_some()).finish_non_exhaustive()
    }
}

impl Database {
    /// A handle that does not keep the database open.
    pub(crate) fn downgrade(&self) -> WeakDatabase {
        WeakDatabase(Arc::downgrade(&self.0))
    }

    /// A sink that gives each event to the database's sink of the moment,
    /// while the database is open somewhere. It serves a part of the
    /// database that tells of failures it goes on past, as its logs do
    /// (RULES.md D40, D56).
    pub(crate) fn events(&self) -> Arc<dyn Diagnostics> {
        Arc::new(Forward(self.downgrade()))
    }
}
