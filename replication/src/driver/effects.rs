//! \[EXTENSION\] What the driver asks its database, carried out in a turn
//! (RULES.md D57): the records committed delivered, the database promoted
//! to serve a view, or deposed and opened again; a state transfer fetched
//! imported (`driver/transfer.rs`).

use std::sync::{Arc, PoisonError};
use std::thread;

use turborel::db::Standby;
use turborel::error::{Result, SqlError};

use super::{Core, Driver, Effect, misuse, position};
use crate::{Input, Lsn};

impl Driver {
    /// \[EXTENSION\] The inputs moved on (`step_inputs`); a failure halts the
    /// driver, telling who asked.
    ///
    /// # Errors
    ///
    /// The driver's failure, or its journal's or transport's.
    pub fn move_on(&self) -> Result<()> {
        let moved = self.step_inputs();
        if let Err(e) = &moved {
            self.fail_stop(e);
        }
        moved
    }

    /// \[EXTENSION\] What the database `db` is asked carried out, in order,
    /// until nothing is, unless a thread carries it out already. A failure
    /// halts the driver, telling who asked.
    ///
    /// # Errors
    ///
    /// The driver's failure, or the database's replay, promotion while it
    /// serves, or opening again; the driver then takes nothing.
    pub fn carry_out(self: &Arc<Self>, db: &dyn Standby) -> Result<()> {
        {
            let mut applying = self.applying.lock().unwrap_or_else(PoisonError::into_inner);
            if applying.is_some() {
                return Ok(());
            }
            *applying = Some(thread::current().id());
        }
        let applied = self.apply(db);
        *self.applying.lock().unwrap_or_else(PoisonError::into_inner) = None;
        self.applied.notify_all();
        if let Err(e) = &applied {
            self.fail_stop(e);
        }
        applied
    }

    /// \[EXTENSION\] Whether the database is asked anything not yet carried
    /// out.
    pub fn owes(&self) -> bool {
        !self.core.lock().unwrap_or_else(PoisonError::into_inner).pending.is_empty()
    }

    /// Carries out what the database is asked, in order, until nothing is.
    pub(super) fn apply(self: &Arc<Self>, db: &dyn Standby) -> Result<()> {
        loop {
            let Some(effect) = self.core()?.pending.pop_front() else { return Ok(()) };
            match effect {
                Effect::Deliver(through) => self.deliver(db, through)?,
                Effect::Serve(view) => self.serve(db, view)?,
                Effect::Stop => self.stop(db)?,
                Effect::Answer(from, frame) => self.answer(db, from, &frame)?,
                Effect::Install => self.install(db)?,
                Effect::Retire => {
                    self.core()?.retired = true;
                    db.retire()?;
                }
            }
            self.changed.notify_all();
        }
    }

    /// \[EXTENSION\] Stops the driver as `halt` does, failing with `why`,
    /// then waits for the turn of another thread that is carrying out
    /// what the database is asked, if one is, to end (RULES.md D1225).
    /// The driver asks the database nothing after it returns, so a
    /// replay, a promotion or an opening again in flight cannot undo what
    /// the caller then does to the database, deposing it before it
    /// closes. Called from within such a turn it does not wait for
    /// itself.
    pub fn settle(&self, why: SqlError) {
        self.halt(why);
        let me = thread::current().id();
        let mut applying = self.applying.lock().unwrap_or_else(PoisonError::into_inner);
        while applying.is_some_and(|by| by != me) {
            applying = self.applied.wait(applying).unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// The records committed through `through` the database lacks,
    /// replayed.
    fn deliver(&self, db: &dyn Standby, through: Lsn) -> Result<()> {
        let records: Vec<(Lsn, Vec<u8>)> = {
            let core = self.core()?;
            if core.holds < core.first {
                return Err(misuse(&format!(
                    "the database holds the log through {}, before the window begins after {}: the records between cannot be given it",
                    core.holds.0, core.first.0
                )));
            }
            let end = core.index(through).map_or(0, |n| n.saturating_add(1)).min(core.records.len());
            let from = core.index(core.holds.max(core.first)).map_or(0, |n| n.saturating_add(1)).min(end);
            let first = core.first;
            core.records
                .get(from..end)
                .unwrap_or_default()
                .iter()
                .enumerate()
                .map(|(i, r)| (position(first, from.saturating_add(i)), r.clone()))
                .collect()
        };
        let Some(&(last, _)) = records.last() else { return Ok(()) };
        db.replay(&mut records.into_iter().map(Ok))?;
        let mut core = self.core()?;
        core.holds = last;
        // [DESIGN] RULES.md D1413: what the database recovers through, opened again.
        core.delivered = core.delivered.max(last);
        core.journal.delivered(last)?;
        core.step(Input::Applied(last))
    }

    /// The database promoted, serving `view`, once it holds the whole log;
    /// a promotion that fails as the service ends meanwhile is let go.
    fn serve(self: &Arc<Self>, db: &dyn Standby, view: u64) -> Result<()> {
        {
            let core = self.core()?;
            if core.serving != Some(view) {
                return Ok(());
            }
            if core.holds != core.op() {
                let (holds, op) = (core.holds.0, core.op().0);
                return Err(misuse(&format!(
                    "a primary serves once its database holds the log it took over: it holds through {holds} of {op}"
                )));
            }
        }
        match db.promote(self.log()) {
            Ok(()) => {
                let core = self.core()?;
                if core.serving == Some(view) {
                    core.watch.serving(view);
                    let mut core = core;
                    core.promoted = true;
                }
                Ok(())
            }
            Err(e) => {
                let core = self.core()?;
                if core.serving == Some(view) { Err(e) } else { Ok(()) }
            }
        }
    }

    /// The database deposed and opened again in place, the position it then
    /// holds the log through told to the consensus. The export served is
    /// let go first: the database opened again is not the one it is of,
    /// and a checkpoint waits on it no more; its fetchers begin again.
    fn stop(&self, db: &dyn Standby) -> Result<()> {
        self.core()?.source = None;
        db.depose()?;
        let holds = db.reopen()?;
        let mut core = self.core()?;
        core.promoted = false;
        core.watch.stopped();
        core.holds = holds;
        core.step(Input::Opened(holds))
    }
}

impl Core {
    /// `ticks` ticks of the consensus, and of a state transfer fetched.
    pub(super) fn ticked(&mut self, ticks: u64) -> Result<()> {
        for _ in 0..ticks {
            self.step(Input::Tick)?;
            self.tick_transfer()?;
        }
        Ok(())
    }
}
