//! \[DESIGN\] A vector index reopened is read on first use, not as the
//! database opens (RULES.md D1495). Each engine keeps in memory what a
//! search needs at once. DiskANN keeps its codes and its cache of hot
//! nodes, HNSW its whole graph, and IVF the map of each row to its list.
//! Reading them as the index is opened reads all of the index, so a
//! database would take longer to open the more vectors it holds.
//!
//! So an index opened by its locator is `Deferred`. It holds its meta page
//! and what opens the engine. The engine is opened by the first call that
//! needs it, a search, a write, a count or its maintenance. The
//! maintenance job finds a deferred index due, so the database's own job
//! opens it soon after the database opens, off any statement's time.
//! Whichever comes first opens it. Another call that comes meanwhile waits
//! for that open to end, then uses the engine it made. An open that fails
//! leaves the index deferred, and the next call tries again, as a budget
//! that refused its memory may have room later.
//!
//! The engine is opened with no lock held, as opening one may call a
//! quantizer, which may be a plug-in (R-ERR-4). A checkpoint of an index
//! not yet opened writes nothing, as nothing changed it.
//!
//! A database tells each index as it opens whether it follows a log and
//! gives it the sink of its structure's changes (RULES.md D1580, D1584).
//! An engine not yet opened keeps both for when it is, and says its
//! method logs its structure, as no change has made it lose the stream.
//! Every other call the log's records make of it opens it.

use std::sync::{Arc, Condvar, Mutex, OnceLock};

use super::ask::Ask;
use super::index::{Engine, EngineRounds};
use crate::catalog::IndexDesc;
use crate::disk::pager::PageId;
use crate::engine::linked::{Applied, LinkSink};
use crate::engine::spread::Spread;
use crate::error::{Code, Result, SqlError};
use crate::index::LoadKind;
use crate::sync::{lock, poisoned};

/// What opens a deferred engine. It may be called again after it failed.
pub(crate) type Opener<E> = Box<dyn Fn() -> Result<E> + Send + Sync>;

/// Whether a deferred engine is being opened.
enum Opening<E> {
    /// Not opened, with what opens it.
    Waiting(Opener<E>),
    /// Being opened by a call, its opener taken.
    Under,
    /// Opened.
    Done,
}

/// \[DESIGN\] An engine opened on first use, as the module says.
pub(crate) struct Deferred<E: Engine> {
    meta: PageId,
    engine: OnceLock<E>,
    opening: Mutex<Opening<E>>,
    ended: Condvar,
    /// The descriptor of a retune that came before the engine could be
    /// opened, given it once it is.
    retuned: Mutex<Option<IndexDesc>>,
    /// \[DESIGN\] (RULES.md D1580, D1584) Whether it follows a log, and
    /// the sink of its structure's changes, given before the engine could
    /// be opened, given it once it is. A database sets both as it opens,
    /// and opening the engine for them would read every index then.
    kept: Mutex<Kept>,
}

/// What a deferred engine is given before it is opened.
#[derive(Default)]
struct Kept {
    /// Whether it follows a log, if it was told.
    following: Option<bool>,
    /// The sink of its structure's changes, if it was given.
    sink: Given,
}

/// Whether a deferred engine was given a sink of its structure's changes.
#[derive(Default)]
enum Given {
    /// Not given.
    #[default]
    Not,
    /// Given this sink, or none.
    Sink(Option<Arc<dyn LinkSink>>),
}

impl Kept {
    /// Gives `engine` what it kept.
    fn give<E: Engine>(self, engine: &E) -> Result<()> {
        if let Some(following) = self.following {
            engine.follow(following);
        }
        match self.sink {
            Given::Not => Ok(()),
            Given::Sink(sink) => engine.link_to(sink, false),
        }
    }
}

impl<E: Engine> Deferred<E> {
    /// `engine`, made now or opened at once.
    pub(crate) fn now(engine: E) -> Deferred<E> {
        let (meta, cell) = (engine.meta(), OnceLock::new());
        // A cell made empty here takes it, so there is no error to keep.
        let _ = cell.set(engine);
        Deferred {
            meta,
            engine: cell,
            opening: Mutex::new(Opening::Done),
            ended: Condvar::new(),
            retuned: Mutex::new(None),
            kept: Mutex::new(Kept::default()),
        }
    }

    /// The engine of meta page `meta`, which `open` opens on first use.
    pub(crate) fn later(meta: PageId, open: Opener<E>) -> Deferred<E> {
        Deferred {
            meta,
            engine: OnceLock::new(),
            opening: Mutex::new(Opening::Waiting(open)),
            ended: Condvar::new(),
            retuned: Mutex::new(None),
            kept: Mutex::new(Kept::default()),
        }
    }

    /// Keeps what `change` sets of what it is given, for the engine once it
    /// is opened, or gives it to the engine opened meanwhile.
    ///
    /// # Errors
    ///
    /// The engine's, and a poisoned lock.
    fn keep(&self, change: impl FnOnce(&mut Kept)) -> Result<()> {
        let mut kept = lock(&self.kept)?;
        change(&mut kept);
        // An open that took what was kept before this came gives it now.
        let Some(engine) = self.opened() else { return Ok(()) };
        std::mem::take(&mut *kept).give(engine)
    }

    /// The engine if it is open.
    pub(crate) fn opened(&self) -> Option<&E> {
        self.engine.get()
    }

    /// The engine, opened now if it is not yet. A call that finds another
    /// opening it waits for that open to end.
    ///
    /// # Errors
    ///
    /// Those of opening it, or SQLCODE -910 if a thread panicked while it
    /// held the state of the open.
    pub(crate) fn engine(&self) -> Result<&E> {
        if let Some(engine) = self.engine.get() {
            return Ok(engine);
        }
        let open = {
            let mut opening = lock(&self.opening)?;
            loop {
                match std::mem::replace(&mut *opening, Opening::Under) {
                    Opening::Waiting(open) => break open,
                    Opening::Under => opening = self.ended.wait(opening).map_err(poisoned)?,
                    Opening::Done => {
                        *opening = Opening::Done;
                        return self.engine.get().ok_or_else(never_opened);
                    }
                }
            }
        };
        // No lock is held while it opens (R-ERR-4).
        let made = open().and_then(|engine| {
            if let Some(desc) = lock(&self.retuned)?.take() {
                engine.retune(&desc);
            }
            std::mem::take(&mut *lock(&self.kept)?).give(&engine)?;
            Ok(engine)
        });
        let mut opening = lock(&self.opening)?;
        let outcome = match made {
            Ok(engine) => {
                // Only the call that took the opener sets it, under the lock,
                // so the cell is empty and there is no error to keep.
                let _ = self.engine.set(engine);
                *opening = Opening::Done;
                self.engine.get().ok_or_else(never_opened)
            }
            Err(e) => {
                *opening = Opening::Waiting(open);
                Err(e)
            }
        };
        drop(opening);
        self.ended.notify_all();
        outcome
    }
}

/// The error of an engine marked opened that is not, which no call makes.
fn never_opened() -> SqlError {
    SqlError::new(Code::Api, "[DESIGN] a vector index marked opened holds no engine")
}

impl<E: Engine> Engine for Deferred<E> {
    const METHOD: &'static str = E::METHOD;
    const LIST_OPTION: &'static str = E::LIST_OPTION;
    const LINKED: bool = E::LINKED;
    fn meta(&self) -> PageId {
        self.meta
    }
    fn insert(&self, vector: &[f32], row: u64) -> Result<()> {
        self.engine()?.insert(vector, row)
    }
    /// Of the engine, which may take its locks once for the run (D1565).
    fn insert_run(&self, run: &[(Vec<f32>, u64)]) -> Result<()> {
        self.engine()?.insert_run(run)
    }
    fn remove(&self, vector: &[f32], row: u64) -> Result<()> {
        self.engine()?.remove(vector, row)
    }
    fn rows(&self, vector: &[f32]) -> Result<Vec<u64>> {
        self.engine()?.rows(vector)
    }
    fn holds(&self, vector: &[f32], row: u64) -> Result<bool> {
        self.engine()?.holds(vector, row)
    }
    fn load(&self, entries: &mut dyn Iterator<Item = Result<(Vec<f32>, u64)>>, spread: &dyn Spread) -> Result<()> {
        self.engine()?.load(entries, spread)
    }
    /// Of the engine, opened to ask. One that cannot be opened spreads no
    /// load, which then fails as it opens it.
    fn spreads(&self, kind: LoadKind) -> bool {
        self.engine().is_ok_and(|engine| engine.spreads(kind))
    }
    /// Of the engine, opened to ask, as `spreads`.
    fn concurrent(&self, kind: LoadKind) -> bool {
        self.engine().is_ok_and(|engine| engine.concurrent(kind))
    }
    fn loaded(&self, kind: LoadKind) -> Result<()> {
        self.engine()?.loaded(kind)
    }
    fn train_built(&self, spread: &dyn Spread) -> Result<bool> {
        self.engine()?.train_built(spread)
    }
    fn entries(&self) -> Box<dyn Iterator<Item = Result<u64>> + Send> {
        match self.engine() {
            Ok(engine) => engine.entries(),
            Err(e) => Box::new(std::iter::once(Err(e))),
        }
    }
    #[cfg(any(test, feature = "test-hooks"))]
    fn contents(&self) -> Result<crate::index::Contents> {
        self.engine()?.contents()
    }
    #[cfg(any(test, feature = "test-hooks"))]
    fn kept_vector(&self, vector: &[f32]) -> Result<Option<Vec<f32>>> {
        self.engine()?.kept_vector(vector)
    }
    #[cfg(any(test, feature = "test-hooks"))]
    fn codes_apart(&self) -> Result<Vec<String>> {
        self.engine()?.codes_apart()
    }
    fn search(&self, query: &[f32], ask: &Ask, filter: Option<&mut dyn FnMut(u64) -> bool>) -> Result<Vec<(f32, u64)>> {
        self.engine()?.search(query, ask, filter)
    }
    /// Unknown while it cannot be opened, as a count the planner reads
    /// cannot report an error.
    fn live(&self) -> Option<u64> {
        self.engine().ok().and_then(Engine::live)
    }
    /// Due while not opened, so the maintenance job opens it.
    fn maintenance_due(&self) -> bool {
        self.opened().is_none_or(Engine::maintenance_due)
    }
    /// An open is work done, so the job goes round again for what the
    /// engine itself has due.
    fn maintain(&self) -> Result<bool> {
        let fresh = self.opened().is_none();
        let worked = self.engine()?.maintain()?;
        Ok(worked || fresh)
    }
    fn flush(&self) -> Result<()> {
        self.opened().map_or(Ok(()), Engine::flush)
    }
    /// Of an engine not yet opened, nothing, as nothing changed it.
    fn fold(&self) -> Result<()> {
        self.opened().map_or(Ok(()), Engine::fold)
    }
    fn free(&self) -> Result<()> {
        self.engine()?.free()
    }
    /// Of an engine not yet opened, it is opened first. A retune cannot
    /// report, so one whose engine cannot be opened now is kept, and given
    /// the engine once it is.
    fn retune(&self, desc: &IndexDesc) {
        match self.engine() {
            Ok(engine) => engine.retune(desc),
            Err(_) => {
                if let Ok(mut retuned) = lock(&self.retuned) {
                    *retuned = Some(desc.clone());
                }
            }
        }
    }
    fn part_cuts(&self, query: &[f32], ask: &Ask, most: usize) -> Option<Vec<Vec<u8>>> {
        self.engine().ok()?.part_cuts(query, ask, most)
    }
    fn part(
        &self,
        query: &[f32],
        ask: &Ask,
        filter: Option<&mut dyn FnMut(u64) -> bool>,
        part: (&[Vec<u8>], usize),
    ) -> Result<Option<Vec<(f32, u64)>>> {
        self.engine()?.part(query, ask, filter, part)
    }
    fn rounds(&self) -> Option<&dyn EngineRounds> {
        self.engine().ok()?.rounds()
    }
    fn fingerprint(&self) -> Option<u64> {
        self.engine().ok()?.fingerprint()
    }
    fn structure_seq(&self) -> Option<u64> {
        self.engine().ok()?.structure_seq()
    }
    const WALKS: bool = E::WALKS;
    fn walk(&self, ask: &Ask) -> Option<crate::index::Walk> {
        self.engine().ok()?.walk(ask)
    }
    fn round(&self, ask: &Ask) -> Option<crate::index::Round> {
        self.engine().ok()?.round(ask)
    }
    fn trained(&self) -> Option<(u64, Vec<u8>)> {
        self.engine().ok()?.trained()
    }
    fn logged(&self, generation: u64) {
        if let Ok(engine) = self.engine() {
            engine.logged(generation);
        }
    }
    fn train_as(&self, state: &[u8]) -> Result<()> {
        self.engine()?.train_as(state)
    }
    /// Kept for the engine while it is not opened, as the database tells
    /// every index as it opens.
    fn follow(&self, following: bool) {
        // `Index::follow` returns nothing, so an error here cannot be
        // told. It is a poisoned lock, this one or one the engine takes as
        // it is given a sink kept for it, which the index's next call
        // meets too as SQLCODE -910.
        let _ = self.keep(|kept| kept.following = Some(following));
    }
    /// Of an engine not yet opened, its method's, as one opened has not
    /// lost the stream.
    fn logs_structure(&self) -> bool {
        self.opened().map_or(E::LINKED, Engine::logs_structure)
    }
    /// A sink kept for the engine while it is not opened, unless its first
    /// run is the whole structure, which opens it.
    fn link_to(&self, sink: Option<Arc<dyn LinkSink>>, whole: bool) -> Result<()> {
        if whole {
            return self.engine()?.link_to(sink, true);
        }
        self.keep(|kept| kept.sink = Given::Sink(sink))
    }
    fn apply_linked(&self, first: u64, deltas: &[u8]) -> Result<Applied> {
        self.engine()?.apply_linked(first, deltas)
    }
    fn begin_run(&self) {
        if let Ok(engine) = self.engine() {
            engine.begin_run();
        }
    }
    fn await_whole(&self) {
        if let Ok(engine) = self.engine() {
            engine.await_whole();
        }
    }
    fn awaits_whole(&self) -> bool {
        self.opened().is_some_and(Engine::awaits_whole)
    }
    /// None of an engine not yet opened, as only applying a run opens one.
    fn whole_run(&self) -> Option<bool> {
        self.opened().and_then(Engine::whole_run)
    }
    #[cfg(feature = "test-hooks")]
    fn scramble_structure(&self) {
        if let Ok(engine) = self.engine() {
            engine.scramble_structure();
        }
    }
    fn carried(&self) -> Option<Vec<u8>> {
        self.engine().ok()?.carried()
    }
    #[cfg(any(test, feature = "test-hooks"))]
    fn listed(&self) -> Result<Option<crate::index::Listed>> {
        self.engine()?.listed()
    }
}

#[cfg(test)]
mod tests;
