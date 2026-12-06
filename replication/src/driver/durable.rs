//! \[DESIGN\] The driver's journal made durable apart from its ticks
//! (RULES.md D1635). A sync of the journal waits on the disk, which a
//! loaded machine can hold for longer than a view timeout. Waited for
//! under the driver's lock, or on the thread that takes its ticks, it
//! held a primary's heartbeats and its database's appends with it, so
//! its backups heard nothing and gave a healthy primary up. So the sync
//! is begun under the lock, waited for with none held, on a job of its
//! own (`DriverJob`), and ended under the lock again, each record made
//! durable then told to the consensus (`Input::Persisted`). A journal
//! that cannot sync apart is synced under the lock, as before.

use std::sync::PoisonError;

use turborel::error::{Result, SqlError};

use super::{Core, Driver, Effect};
use crate::Input;

impl Driver {
    /// \[DESIGN\] The journal's writes given so far made durable, and the
    /// consensus stepped with a `Persisted` for each record made so, as
    /// the module's documentation describes. One sync is in flight at a
    /// time. Another thread making the journal durable meanwhile is waited
    /// for, and the driver's ticks and frames are not.
    ///
    /// # Errors
    ///
    /// The driver's failure, or its journal's.
    pub fn make_durable(&self) -> Result<()> {
        let _one = self.syncing.lock().unwrap_or_else(PoisonError::into_inner);
        let wait = {
            let mut core = self.core()?;
            match core.journal.begin_sync() {
                Ok(Some(wait)) => wait,
                Ok(None) => return core.answer(),
                Err(e) => return Err(core.failing(e)),
            }
        };
        let waited = wait();
        let mut core = self.core()?;
        if let Err(e) = waited {
            return Err(core.failing(e));
        }
        let durable = core.journal.end_sync();
        for at in durable {
            core.step(Input::Persisted(at))?;
        }
        core.owe_delivery();
        drop(core);
        self.changed.notify_all();
        Ok(())
    }
}

impl Core {
    /// \[DESIGN\] The records the consensus asked delivered given the
    /// database through where the journal's delivered entries are durable
    /// (RULES.md D4140, D4141). A backup serves what its database was
    /// given, so it never serves through a position a crash could take
    /// from it. The entry rides the sync that follows, a group commit's
    /// own under load, so no sync is added for it. A journal that keeps no
    /// entry gives no bound, and its records are given at once. A database
    /// retired, or asked to be, takes nothing more (RULES.md D3330).
    pub(super) fn owe_delivery(&mut self) {
        let lasting = self.journal.delivered_durable().unwrap_or(self.delivered);
        self.lasting = self.lasting.max(lasting.min(self.delivered));
        let through = self.asked.min(self.lasting);
        let owed = self.pending.iter().any(|e| matches!(e, Effect::Deliver(at) if *at >= through));
        let retiring = self.retired || self.pending.contains(&Effect::Retire);
        if through > self.holds && !owed && !retiring {
            self.pending.push_back(Effect::Deliver(through));
        }
    }

    /// `e`, the journal's, kept as the driver's failure, after which it
    /// takes nothing, because the consensus counted on what failed.
    pub(super) fn failing(&mut self, e: SqlError) -> SqlError {
        self.failed = Some(e.clone());
        e
    }

    /// Makes the journal durable under the driver's lock, and steps the
    /// consensus with a `Persisted` for each record it made so, until none
    /// is owed. It is how a journal that cannot sync apart is synced.
    pub(super) fn answer(&mut self) -> Result<()> {
        loop {
            let durable = match self.journal.sync() {
                Ok(durable) => durable,
                Err(e) => return Err(self.failing(e)),
            };
            if durable.is_empty() {
                self.owe_delivery();
                return Ok(());
            }
            for at in durable {
                self.step(Input::Persisted(at))?;
            }
        }
    }
}
