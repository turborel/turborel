//! \[DESIGN\] (RULES.md D4288) The graph indexes a database serving builds
//! again of its rows in the background. An index whose run of its whole
//! graph no log will end, as a promotion or a recovery to serve finds one
//! a crash or a view change cut, holds part of its graph. The database
//! serves at once. The index keeps its run begun, so every approximate
//! search of it declines (RULES.md D1584), it follows, so it logs no delta
//! of the part, and a checkpoint leaves it out, so the next open finds it
//! unbuilt. The index rebuild job builds it again as ALTER INDEX REBUILD
//! does, a new structure defined beside the writers and filled, which
//! takes the old one's place and logs a run of its whole after it, so
//! every member following ends with the graph the primary serves. No
//! statement asked for the build, so it yields to a definition of its
//! table, which stops its fill and waits for it to let go
//! (`Transactions::yielding`).

use std::sync::Arc;
use std::time::Duration;

use super::{Database, IndexSpec, State};
use crate::db::background::AGAIN;
use crate::db::fill::{Asked, asking};
use crate::diagnostics::Event;
use crate::error::{Code, Result, SqlError};
use crate::txn::{Rebuild, Stop};

impl State {
    /// The indexes holding a run of their whole structure begun and not
    /// ended, by name.
    fn cut_runs(&self) -> Vec<String> {
        let mut cut: Vec<String> = self.indexes.iter().filter(|(_, i)| i.whole_run() == Some(false)).map(|(n, _)| n.clone()).collect();
        cut.retain(|n| self.catalog.index(n).is_some());
        cut.sort();
        cut
    }

    /// \[DESIGN\] (RULES.md D4288) Why index `name` is not ready, if it is
    /// not: it is due to be built again, or holds a run of its whole begun
    /// that its stream has not yet ended. Its approximate searches decline
    /// meanwhile.
    pub(crate) fn not_ready(&self, name: &str) -> Option<String> {
        if let Some(rebuild) = self.tx.rebuild_of(name) {
            return Some(rebuild.reason());
        }
        let begun = self.indexes.get(name).is_some_and(|i| i.whole_run() == Some(false));
        begun.then(|| "a run of its whole graph is begun and not yet ended; approximate searches decline".to_owned())
    }

    /// A name for index `name` built again that names no index, nor one
    /// being built.
    fn rebuilt_name(&self, name: &str) -> String {
        // One of as many names as there are indexes, and one more, is free.
        let free = |n: &String| self.catalog.index(n).is_none() && !self.building.contains(n);
        let mut names = (1..=self.indexes.len().saturating_add(1)).map(|k| match k {
            1 => format!("{name} (rebuilt)"),
            k => format!("{name} (rebuilt {k})"),
        });
        names.clone().find(free).or_else(|| names.next_back()).unwrap_or_default()
    }
}

impl Database {
    /// \[DESIGN\] (RULES.md D4288) Notes each index of a database serving
    /// that holds a run of its whole begun and not ended as due to be
    /// built again, has it follow, so it logs nothing of the part it
    /// holds, and asks for the index rebuild job. A database following
    /// notes none, as the stream brings the rest of each run.
    ///
    /// # Errors
    ///
    /// A database closed.
    pub(in crate::db) fn defer_cut_runs(&self) -> Result<()> {
        let st = self.snapshot()?;
        if st.holding() || st.tx.follows() {
            return Ok(());
        }
        let cut = st.cut_runs();
        if cut.is_empty() {
            return Ok(());
        }
        for name in &cut {
            st.index_of(name)?.follow(true);
        }
        for name in &cut {
            st.tx.note_rebuild_due(name);
        }
        self.request_rebuilds();
        Ok(())
    }

    /// The definition of index `name` built again under a name no index
    /// holds, unless it was dropped, or built again by other means, so it
    /// holds no run begun and is passed over.
    fn rebuild_spec(&self, name: &str) -> Result<Option<IndexSpec>> {
        let current = self.snapshot()?;
        let Some(ix) = current.catalog.index(name).cloned() else { return Ok(None) };
        if current.index_of(name)?.whole_run() != Some(false) {
            return Ok(None);
        }
        let table =
            current.catalog.table(&ix.table).ok_or_else(|| SqlError::new(Code::Api, format!("[EXTENSION] no table {}", ix.table)))?;
        let columns = ix.columns.iter().filter_map(|&c| table.columns.get(c)).map(|c| c.name.clone()).collect();
        Ok(Some(IndexSpec {
            name: current.rebuilt_name(name),
            table: ix.table.clone(),
            columns,
            method: ix.method.clone(),
            options: ix.options.clone(),
            nulls: ix.nulls,
            expressions: ix.texts(),
        }))
    }

    /// Takes out and discards a structure named `built` that no index of
    /// the catalog is, as a build that failed or yielded leaves. A writer
    /// that kept it up to date holds it until its undo is done.
    fn clear_rebuilt(&self, built: &str) -> Result<()> {
        self.change(|next| {
            if next.catalog.index(built).is_none()
                && let Some(left) = next.indexes.remove(built)
            {
                left.discard();
            }
            Ok(())
        })
    }

    /// Builds again index `name`, of its rows, beside its writers, and puts
    /// it in the old one's place, its whole run logged after it, as ALTER
    /// INDEX REBUILD does (`Database::altered_index`). One passed over
    /// (`rebuild_spec`) is done. The build yields to a definition of its
    /// table, which stops it, and then is due again; so does one that met
    /// such a definition holding the table. Whether it is done.
    fn rebuild_cut(&self, name: &str) -> Result<bool> {
        let Some(spec) = self.rebuild_spec(name)? else { return Ok(true) };
        self.snapshot()?.tx.note_rebuild(name, Some(Rebuild::Building));
        self.clear_rebuilt(&spec.name)?;
        let stop = Arc::new(Stop::default());
        let window = stop.window();
        let asked = Asked::yielding(&*self.snapshot()?, Arc::clone(&stop));
        let built = asking(asked, || {
            self.build_index(&spec, &|st, _| {
                #[cfg(feature = "test-hooks")]
                hooks::failed(name)?;
                st.swap_index((&spec.name, name))?;
                st.log_built(&spec.table);
                st.link_built(name)
            })
        });
        drop(window);
        match built {
            Ok(()) => Ok(true),
            Err(e) => {
                self.clear_rebuilt(&spec.name)?;
                if matches!(e.code, Code::Cancelled | Code::Conflict) { Ok(false) } else { Err(e) }
            }
        }
    }
}

/// \[DESIGN\] (RULES.md D4288) The index rebuild job's work. It builds
/// again each index noted due, one after another. One dropped meanwhile,
/// or built again by other means, is passed over. A database following, as
/// a view change made it, builds none, and forgets them, as the primary
/// it follows builds them. A build that fails leaves the index declining,
/// its failure told in INDEXES, and the job fails, so it runs again a
/// second later. One that yielded to a definition of its table stays due,
/// and the job runs again a second later.
///
/// # Errors
///
/// A database closed. The first build's error.
pub(in crate::db) fn rebuilt(db: &Database) -> Result<Option<Duration>> {
    let st = db.snapshot()?;
    if st.holding() || st.tx.follows() {
        st.tx.forget_rebuilds();
        return Ok(None);
    }
    let (mut failed, mut again) = (None, None);
    for name in st.tx.rebuilds().into_keys() {
        match db.rebuild_cut(&name) {
            Ok(true) => st.tx.note_rebuild(&name, None),
            Ok(false) => {
                st.tx.note_rebuild(&name, Some(Rebuild::Due));
                again = Some(AGAIN);
            }
            Err(e) => {
                st.tx.note_rebuild(&name, Some(Rebuild::Failed(e.msg.clone())));
                db.emit(&Event::Failed(e.clone()));
                failed = failed.or(Some(e));
            }
        }
    }
    failed.map_or(Ok(again), Err)
}

/// Test hooks of the index rebuild job.
#[cfg(feature = "test-hooks")]
pub(crate) mod hooks {
    use std::sync::Mutex;

    use crate::error::{Code, Result, SqlError};

    /// The indexes whose next build again fails as it would take the old
    /// one's place, the new one then left defined and filled.
    static FAILING: Mutex<Vec<String>> = Mutex::new(Vec::new());

    /// What runs once an index of a name is defined to be built, before it
    /// is filled.
    type Defined = (String, Box<dyn FnOnce() + Send>);

    /// The work `while_building` was given.
    static DEFINED: Mutex<Vec<Defined>> = Mutex::new(Vec::new());

    /// Has `work` run, once, as the next build of an index named `name` is
    /// defined and before it is filled, so a writer's changes meet it as a
    /// build beside writers.
    pub fn while_building(name: &str, work: Box<dyn FnOnce() + Send>) {
        if let Ok(mut defined) = DEFINED.lock() {
            defined.push((name.to_owned(), work));
        }
    }

    /// Runs the work `while_building` was given for index `name`, if any.
    pub(in crate::db) fn defined(name: &str) {
        let work = DEFINED.lock().ok().and_then(|mut d| d.iter().position(|(n, _)| n == name).map(|at| d.remove(at).1));
        if let Some(work) = work {
            work();
        }
    }

    /// Asks for `db`'s index rebuild job, as a database promoted does, so
    /// the program runs it when it runs what is due.
    pub fn ask_rebuilds(db: &crate::db::Database) {
        db.request_rebuilds();
    }

    /// Has the next build again of index `name` by the index rebuild job
    /// fail once filled, before it takes the old one's place.
    pub fn fail_next_rebuild(name: &str) {
        if let Ok(mut failing) = FAILING.lock() {
            failing.push(name.to_owned());
        }
    }

    /// Fails, once, if `fail_next_rebuild` named index `name`.
    pub(super) fn failed(name: &str) -> Result<()> {
        let mut failing = FAILING.lock().map_err(|_| SqlError::new(Code::Api, "[DESIGN] a test hook's lock is poisoned"))?;
        match failing.iter().position(|n| n == name) {
            Some(at) => {
                failing.remove(at);
                Err(SqlError::new(Code::Io, format!("[DESIGN] the build again of {name} fails, as a test asked")))
            }
            None => Ok(()),
        }
    }
}
