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
//! every member following ends with the graph the primary serves.

use std::collections::BTreeMap;
use std::time::Duration;

use super::{Database, IndexSpec, State};
use crate::diagnostics::Event;
use crate::error::{Code, Result, SqlError};

/// \[DESIGN\] Where the build again of an index stands, as INDEXES tells
/// it (`State::rebuilding`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Rebuilding {
    /// Due, the job not yet at it.
    Due,
    /// The job builds it now.
    Building,
    /// The job's last build of it failed, with this error. It is tried again.
    Failed(String),
}

impl Rebuilding {
    /// Why an index so is not ready, as INDEXES tells it.
    pub(crate) fn reason(&self) -> String {
        match self {
            Rebuilding::Due => "its graph is to be built again of its rows; approximate searches read the table".to_owned(),
            Rebuilding::Building => "its graph is being built again of its rows; approximate searches read the table".to_owned(),
            Rebuilding::Failed(e) => format!("its graph's build again of its rows failed and is tried again: {e}"),
        }
    }
}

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
        if let Some(rebuilding) = self.rebuilding.get(name) {
            return Some(rebuilding.reason());
        }
        let begun = self.indexes.get(name).is_some_and(|i| i.whole_run() == Some(false));
        begun.then(|| "a run of its whole graph is begun and not yet ended; approximate searches read the table".to_owned())
    }

    /// A name for index `name` built again that names no index, nor a
    /// structure a build of that name left.
    fn rebuilt_name(&self, name: &str) -> String {
        let free = |n: &String| self.catalog.index(n).is_none() && !self.building.contains(n);
        (1_u32..).map(|k| if k == 1 { format!("{name} (rebuilt)") } else { format!("{name} (rebuilt {k})") }).find(free).unwrap_or_default()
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
        drop(st);
        self.change(|st| {
            for name in &cut {
                st.rebuilding.entry(name.clone()).or_insert(Rebuilding::Due);
            }
            Ok(())
        })?;
        self.request_rebuilds();
        Ok(())
    }

    /// Builds again index `name`, of its rows, beside its writers, and puts
    /// it in the old one's place, its whole run logged after it, as ALTER
    /// INDEX REBUILD does (`Database::altered_index`). Whether it was built:
    /// false if the index was dropped meanwhile.
    fn rebuild_cut(&self, name: &str) -> Result<bool> {
        let current = self.snapshot()?;
        let Some(ix) = current.catalog.index(name).cloned() else { return Ok(false) };
        let table = current.catalog.table(&ix.table).ok_or_else(|| SqlError::new(Code::Api, format!("[EXTENSION] no table {}", ix.table)))?;
        let columns = ix.columns.iter().filter_map(|&c| table.columns.get(c)).map(|c| c.name.clone()).collect();
        let built = current.rebuilt_name(name);
        let spec = IndexSpec {
            name: built.clone(),
            table: ix.table.clone(),
            columns,
            method: ix.method.clone(),
            options: ix.options.clone(),
            nulls: ix.nulls,
            expressions: ix.texts(),
        };
        drop(current);
        self.change(|st| {
            // A structure a failed build of that name left goes first.
            if let Some(left) = st.indexes.remove(&built) {
                left.discard();
            }
            st.rebuilding.insert(name.to_owned(), Rebuilding::Building);
            Ok(())
        })?;
        let made = self.build_index(&spec, &|st, _| {
            #[cfg(feature = "test-hooks")]
            hooks::failed(name)?;
            st.swap_index((&built, name))?;
            st.rebuilding.remove(name);
            st.log_built(&ix.table);
            st.link_built(name)
        });
        match made {
            Ok(()) => Ok(true),
            Err(_) if self.snapshot()?.catalog.index(name).is_none() => Ok(false),
            Err(e) => Err(e),
        }
    }
}

/// \[DESIGN\] (RULES.md D4288) The index rebuild job's work. It builds
/// again each index noted due, one after another. One dropped meanwhile,
/// or built again by other means, is passed over. A database following, as
/// a view change made it, builds none, and forgets them, as the primary
/// it follows builds them. A build that fails leaves the index declining,
/// its failure told in INDEXES, and the job fails, so it runs again a
/// second later.
///
/// # Errors
///
/// A database closed. The first build's error.
pub(in crate::db) fn rebuilt(db: &Database) -> Result<Option<Duration>> {
    let st = db.snapshot()?;
    if st.holding() || st.tx.follows() {
        if !st.rebuilding.is_empty() {
            db.change(|st| {
                st.rebuilding.clear();
                Ok(())
            })?;
        }
        return Ok(None);
    }
    let due: BTreeMap<String, Rebuilding> = st.rebuilding.iter().map(|(n, r)| (n.clone(), r.clone())).collect();
    drop(st);
    let mut failed = None;
    for name in due.keys() {
        let cut = db.snapshot()?.index_of(name).is_ok_and(|i| i.whole_run() == Some(false));
        let built = if cut { db.rebuild_cut(name) } else { Ok(false) };
        match built {
            Ok(_) => db.change(|st| {
                st.rebuilding.remove(name);
                Ok(())
            })?,
            Err(e) => {
                db.change(|st| {
                    st.rebuilding.insert(name.clone(), Rebuilding::Failed(e.msg.clone()));
                    Ok(())
                })?;
                db.emit(&Event::Failed(e.clone()));
                failed = failed.or(Some(e));
            }
        }
    }
    failed.map_or(Ok(None), Err)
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
