//! \[EXTENSION\] What the driver asks its database, carried out in a turn
//! (RULES.md D57). The records committed are delivered. The database is
//! promoted to serve a view, or deposed and opened again. A state transfer
//! fetched is imported (`driver/transfer.rs`). A removed replica's database
//! is retired.

use std::sync::{Arc, PoisonError};
use std::thread;

use turborel::db::Standby;
use turborel::error::{Result, SqlError};

use super::{Core, Driver, misuse, position};
use crate::{Input, Lsn, ReplicaEvent, ReplicaId};

/// What the database is to do, as the consensus asked, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Effect {
    /// Replay the records committed through this position it lacks.
    Deliver(Lsn),
    /// Serve as primary of the view.
    Serve(u64),
    /// Stop serving, deposed and opened again.
    Stop,
    /// \[DESIGN\] Deposed and opened again as the driver is started again,
    /// though it fails again meanwhile (RULES.md D1429).
    Restart,
    /// \[EXTENSION\] Answer a state transfer's request, a frame from a
    /// replica, out of the database's export (RULES.md D57).
    Answer(ReplicaId, Vec<u8>),
    /// \[EXTENSION\] Install the state transfer fetched.
    Install,
    /// \[EXTENSION\] Retire the database, as the replica is removed from the
    /// group [VRR §7].
    Retire,
}

impl Driver {
    /// \[EXTENSION\] The inputs moved on (`step_inputs`). A failure halts the
    /// driver, telling who asked.
    ///
    /// # Errors
    ///
    /// The driver's failure, or its journal's or transport's.
    pub fn move_on(&self) -> Result<()> {
        self.stopping(self.step_inputs())
    }

    /// \[DESIGN\] The frames and ticks moved on (`take_inputs`), the
    /// journal not made durable, as the driver's job takes them (RULES.md
    /// D1635). A failure halts the driver, telling who asked.
    ///
    /// # Errors
    ///
    /// The driver's failure, or its journal's or transport's.
    pub fn move_inputs(&self) -> Result<()> {
        self.stopping(self.take_inputs())
    }

    /// \[DESIGN\] The journal made durable (`make_durable`), as the
    /// driver's sync job makes it (RULES.md D1635). A failure halts the
    /// driver, telling who asked.
    ///
    /// # Errors
    ///
    /// The driver's failure, or its journal's.
    pub fn move_durable(&self) -> Result<()> {
        self.stopping(self.make_durable())
    }

    /// `moved`, a step's outcome, its failure halting the driver.
    fn stopping(&self, moved: Result<()>) -> Result<()> {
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
    /// serves, or opening again. The driver then takes nothing.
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
            let Some(effect) = self.next_effect()? else { return Ok(()) };
            let kind = match &effect {
                Effect::Deliver(at) => format!("deliver through {}", at.0),
                Effect::Serve(view) => format!("serve {view}"),
                Effect::Stop => "stop".to_owned(),
                Effect::Restart => "restart".to_owned(),
                Effect::Answer(from, _) => format!("answer {}", from.0),
                Effect::Install => "install".to_owned(),
                Effect::Retire => "retire".to_owned(),
            };
            let began = std::time::Instant::now();
            turborel::repro_trace(&format!("driver {:p} begins {kind}, holds {}", Arc::as_ptr(self), self.holds().0));
            match effect {
                Effect::Deliver(through) => self.deliver(db, through)?,
                Effect::Serve(view) => self.serve(db, view)?,
                Effect::Stop | Effect::Restart => self.stop(db)?,
                Effect::Answer(from, frame) => self.answer(db, from, &frame)?,
                Effect::Install => self.install(db)?,
                Effect::Retire => self.retire(db)?,
            }
            turborel::repro_trace(&format!("driver {:p} ends {kind} in {:?}, holds {}", Arc::as_ptr(self), began.elapsed(), self.holds().0));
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
    /// itself. The export it serves is let go, so the database's close
    /// waits on it no more, as it holds the checkpoints off (RULES.md
    /// D2936).
    pub fn settle(&self, why: SqlError) {
        self.halt(why);
        {
            let mut core = self.core.lock().unwrap_or_else(PoisonError::into_inner);
            core.pending.clear();
            core.source = None;
        }
        let me = thread::current().id();
        let mut applying = self.applying.lock().unwrap_or_else(PoisonError::into_inner);
        while applying.is_some_and(|by| by != me) {
            applying = self.applied.wait(applying).unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// The records committed through `through` the database lacks,
    /// replayed. \[DESIGN\] It is asked through where the journal's
    /// delivered entries are durable at most (`Core::owe_delivery`), so a
    /// crash never opens the database again behind what it served
    /// (RULES.md D4140).
    fn deliver(&self, db: &dyn Standby, through: Lsn) -> Result<()> {
        // Counts of the records held, each copied only as the replay takes
        // it (RULES.md D3307).
        let records: Vec<(Lsn, crate::Record)> = {
            let core = self.core()?;
            // [EXTENSION] RULES.md D3622. A database made anew holds less
            // than the window; the state its replica fetches comes first,
            // and the records after it are given then.
            if core.holds < core.first && (core.fetching.is_some() || core.installs.awaited()) {
                return Ok(());
            }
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
                .map(|(i, r)| (position(first, from.saturating_add(i)), crate::Record::clone(r)))
                .collect()
        };
        let Some(&(last, _)) = records.last() else { return Ok(()) };
        db.replay(&mut records.into_iter().map(|(at, record)| Ok((at, record.to_vec()))))?;
        let mut core = self.core()?;
        core.holds = last;
        core.step(Input::Applied(last))?;
        core.serve_owed();
        Ok(())
    }

    /// The database promoted, serving `view`, once it holds the whole log. A
    /// promotion that fails as the service ends meanwhile is let go.
    /// \[DESIGN\] One whose database holds less waits, told, and is asked
    /// again once a delivery or an install gives it the rest (RULES.md
    /// D3804). One whose database awaits its group's state, its log lost,
    /// waits so too, though the log it took over is empty, as a group of
    /// one's is (RULES.md D3806).
    fn serve(self: &Arc<Self>, db: &dyn Standby, view: u64) -> Result<()> {
        let awaits = db.awaits_state();
        let service = {
            let mut core = self.core()?;
            if core.serving != Some(view) {
                return Ok(());
            }
            if core.holds != core.op() || awaits {
                let (holds, op) = (core.holds, core.op());
                core.watch.serve_waits(view, holds, op);
                core.owed = Some(view);
                return Ok(());
            }
            core.owed = None;
            core.services.last()
        };
        // Of this service alone, so a commit of it in flight as it ends is
        // never answered by a later one (RULES.md D3112).
        match db.promote(Arc::new(super::log::GroupLog::serving(Arc::clone(self), service))) {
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
    /// let go first, because the database opened again is not the one it is
    /// of, and a checkpoint waits on it no more. Its fetchers begin again.
    fn stop(&self, db: &dyn Standby) -> Result<()> {
        let unsynced = {
            let mut core = self.core.lock().unwrap_or_else(PoisonError::into_inner);
            core.source = None;
            core.failed.is_none() && core.lasting < core.delivered
        };
        // [DESIGN] RULES.md D4142. A delivered entry not yet durable is made
        // so first, apart from the lock, so the database opened again holds
        // what it served and holds it after a crash too.
        if unsynced {
            self.make_durable()?;
        }
        db.depose()?;
        let holds = db.reopen()?;
        let mut core = self.core.lock().unwrap_or_else(PoisonError::into_inner);
        core.promoted = false;
        core.watch.stopped();
        core.holds = holds;
        // Failed again since it was started, it is told where the database
        // holds the log as it is started the next time.
        if core.failed.is_some() {
            return Ok(());
        }
        core.step(Input::Opened(holds))
    }

    /// \[DESIGN\] What the database is asked next, if anything. A driver
    /// failed is asked nothing more, but for the deposition and opening
    /// again of its database that starting it again asked for. That is
    /// carried out though it failed again before it moved on, as a replica
    /// in a view change does persisting its view, so the database is opened
    /// again each try (RULES.md D1429).
    ///
    /// # Errors
    ///
    /// The driver's failure, if it failed and owes no such opening.
    fn next_effect(&self) -> Result<Option<Effect>> {
        let mut core = self.core.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(failed) = core.failed.clone()
            && !matches!(core.pending.front(), Some(Effect::Restart))
        {
            return Err(failed);
        }
        Ok(core.pending.pop_front())
    }

    /// The database retired, its replica removed. Then the removal is told,
    /// if the consensus told it meanwhile (RULES.md D1431).
    fn retire(self: &Arc<Self>, db: &dyn Standby) -> Result<()> {
        db.retire()?;
        let mut core = self.core()?;
        core.retired = true;
        if std::mem::take(&mut core.removal_untold) {
            core.watch.event(&ReplicaEvent::Removed);
        }
        Ok(())
    }
}

impl Core {
    /// \[DESIGN\] `event` told, but a replica's removal only once its
    /// database is retired, so no statement is served after it is told
    /// (RULES.md D1431). The retirement is carried out on the database's
    /// job, after the consensus moved on (D1425).
    pub(super) fn tell(&mut self, event: &ReplicaEvent) {
        if matches!(event, ReplicaEvent::Removed) && !self.retired {
            self.removal_untold = true;
            return;
        }
        self.watch.event(event);
    }

    /// `ticks` ticks of the consensus, and of a state transfer fetched.
    /// \[DESIGN\] Taken at once, as the driver did not run while they came
    /// due, all but the last are late (`Input::LateTick`), so they count as
    /// one silence (RULES.md D1624).
    pub(super) fn ticked(&mut self, ticks: u64) -> Result<()> {
        for k in 1..=ticks {
            self.step(if k < ticks { Input::LateTick } else { Input::Tick })?;
            self.tick_transfer()?;
            self.tell_room()?;
        }
        if ticks > 0 {
            self.measure_lags();
        }
        Ok(())
    }
}
