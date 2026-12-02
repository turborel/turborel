//! \[DESIGN\] A driver started again in place after its journal failed
//! (RULES.md D1429). A write or sync of the journal that fails, as a full
//! disk makes it, halts the driver, since the consensus counted on what
//! failed (D25, D57). The journal may then hold less than the consensus
//! thinks, so nothing of the replica's memory is kept. Its journal is let
//! go and opened again from its files, as a crash would leave them. Its
//! consensus is made again from what that holds, and recovers from the
//! group as a replica started again does [VRR §4.3]. Its database is
//! deposed and opened again in place, holding what the journal recovered. So a
//! replica whose disk filled for a while serves again once it writes,
//! with no restart of its node. Its jobs start it again (`DriverJob`),
//! waiting longer after each try while its journal still fails.

use std::collections::BTreeMap;
use std::sync::{Arc, PoisonError};

use turborel::error::{Code, Result, SqlError};
use turborel::log::marks::ByteMarks;

use super::{Core, Driver, Effect};
use crate::{Consensus, Journal, Lsn, Mark, Recovered};

/// \[EXTENSION\] What makes a driver's consensus and journal again from
/// its files, as its node would start (RULES.md D1429). It gives the
/// journal opened again, what it holds, and a consensus made from that.
pub type Remake = Arc<dyn Fn() -> Result<(Box<dyn Consensus>, Box<dyn Journal>, Recovered)> + Send + Sync>;

impl Driver {
    /// \[DESIGN\] Starts it again with what `remake` makes (RULES.md
    /// D1429), if it failed of an I/O error (SQLCODE -915) and no turn
    /// carries out what its database is asked. Its journal is let go first,
    /// then opened again, its consensus made from what that holds, and its
    /// database is to be deposed and opened again. It tells whether it was
    /// started.
    ///
    /// # Errors
    ///
    /// Its failure, if that was not of I/O, and `remake`'s, after which it
    /// stays failed.
    pub fn start_again(&self, remake: &Remake) -> Result<bool> {
        let applying = self.applying.lock().unwrap_or_else(PoisonError::into_inner);
        if applying.is_some() {
            return Ok(false);
        }
        // \[DESIGN\] A sync in flight ends first, so none of the journal let
        // go ends after its replacement is made (RULES.md D1635).
        let syncing = self.syncing.lock().unwrap_or_else(PoisonError::into_inner);
        let mut core = self.core.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(failed) = core.failed.clone() else { return Ok(false) };
        if failed.code != Code::Io {
            return Err(failed);
        }
        // Its files are let go before they are opened again.
        core.journal = Box::new(Gone);
        let made = remake();
        let (consensus, journal, recovered) = match made {
            Ok(made) => made,
            Err(e) => {
                core.failed = Some(e.clone());
                return Err(e);
            }
        };
        core.started_again(consensus, journal, recovered);
        drop((core, syncing, applying));
        self.changed.notify_all();
        Ok(true)
    }
}

impl Core {
    /// Its consensus and journal those given, and its log what `recovered`
    /// holds. Its service, its fetch and its export served are cleared as
    /// in a driver new. Its database is asked to be deposed and opened
    /// again, which tells the consensus where it holds the log
    /// (`Input::Opened`). A retirement is kept. The ticks its reads count
    /// are brought to those taken, as a failure part way through stepping
    /// them took more than it stepped (`Gate::caught_up`).
    fn started_again(&mut self, consensus: Box<dyn Consensus>, journal: Box<dyn Journal>, recovered: Recovered) {
        self.consensus = consensus;
        // The consensus made again knows nothing of the links yet.
        self.spoken = super::spoken::Spoken::default();
        self.journal = journal;
        self.first = recovered.first;
        self.marks = ByteMarks::of(recovered.records.iter().map(Vec::as_slice));
        self.records = recovered.records;
        self.delivered = recovered.delivered;
        self.committed = Lsn(0);
        self.serving = None;
        self.service_start = Lsn(0);
        self.own = BTreeMap::new();
        self.doubted = BTreeMap::new();
        self.pending.clear();
        self.pending.push_back(Effect::Restart);
        self.assigned = None;
        self.fetching = None;
        self.source = None;
        self.failed = None;
        self.gate.caught_up();
        self.gate_reads();
    }
}

/// A journal let go, which holds nothing and takes nothing.
struct Gone;

/// What a journal let go refuses with (SQLCODE -915).
fn gone() -> SqlError {
    SqlError::new(Code::Io, "[DESIGN] RULES.md D1429: the journal was let go to be opened again")
}

impl Journal for Gone {
    fn durable(&self) -> bool {
        false
    }
    fn persist(&mut self, _at: Lsn, _record: &[u8]) -> Result<()> {
        Err(gone())
    }
    fn truncate(&mut self, _after: Lsn) -> Result<()> {
        Err(gone())
    }
    fn retain(&mut self, _through: Lsn) -> Result<()> {
        Err(gone())
    }
    fn mark(&mut self, _at: Lsn, _mark: &Mark) -> Result<()> {
        Err(gone())
    }
    fn persist_state(&mut self, _state: &[u8]) -> Result<()> {
        Err(gone())
    }
    fn sync(&mut self) -> Result<Vec<Lsn>> {
        Err(gone())
    }
    fn flush(&mut self) -> Result<Vec<Lsn>> {
        Err(gone())
    }
}
