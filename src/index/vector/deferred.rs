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

use std::sync::{Condvar, Mutex, OnceLock};

use super::ask::Ask;
use super::index::Engine;
use crate::catalog::IndexDesc;
use crate::disk::pager::PageId;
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
}

impl<E: Engine> Deferred<E> {
    /// `engine`, made now or opened at once.
    pub(crate) fn now(engine: E) -> Deferred<E> {
        let (meta, cell) = (engine.meta(), OnceLock::new());
        // A cell made empty here takes it, so there is no error to keep.
        let _ = cell.set(engine);
        Deferred { meta, engine: cell, opening: Mutex::new(Opening::Done), ended: Condvar::new(), retuned: Mutex::new(None) }
    }

    /// The engine of meta page `meta`, which `open` opens on first use.
    pub(crate) fn later(meta: PageId, open: Opener<E>) -> Deferred<E> {
        Deferred {
            meta,
            engine: OnceLock::new(),
            opening: Mutex::new(Opening::Waiting(open)),
            ended: Condvar::new(),
            retuned: Mutex::new(None),
        }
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
    fn meta(&self) -> PageId {
        self.meta
    }
    fn insert(&self, vector: &[f32], row: u64) -> Result<()> {
        self.engine()?.insert(vector, row)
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
}

#[cfg(test)]
mod tests;
