//! \[EXTENSION\] A range's log as the log service keeps it, the log of a
//! database on a page node or a compute node (RULES.md D3105). Its records
//! are the group's committed records, read through the client in batches.
//! It takes appends only once its writer holds a claim (`claim`). A page
//! node's never does, and follows. Each append is one request, and a sync
//! waits for the group to commit it.
//!
//! A position is the group's, so the positions of its records skip those
//! of the service's own records, a claim or a floor. Positions only rise,
//! as the log's contract asks. A sync of a record appended in a view that
//! ended fails, as the record may have been replaced, and the database
//! then takes no change until it is opened again (RULES.md D25), its
//! commit in doubt. The records its writer appended and the group has not
//! yet committed are held here, so a read of the log sees them.
//!
//! The service keeps the records a page node's checkpoints may still need,
//! as its floor says, so the database's own truncation lets nothing go.
//! The bytes between two positions are counted from the records it
//! appended, as the positions do not count them.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use turborel::db::{LogStorage, OpenedLog, StorePlace};
use turborel::error::{Code, Result, SqlError, SqlState};
use turborel::log::{Log, LogCapabilities, Records};
use turborel_replication::Lsn;

use super::client::LogClient;

/// \[DESIGN\] The bytes of records a read asks for at once.
const READ_BYTES: u32 = 1 << 20;

/// \[EXTENSION\] A range's log, kept by the log service.
pub struct ServiceLog {
    client: Arc<LogClient>,
    /// The claim its writer holds, 0 if none.
    epoch: AtomicU64,
    /// The nonce of its writer, as its claim names it.
    nonce: AtomicU64,
    /// The position after the last record it knows.
    end: AtomicU64,
    /// Through where it knows the group committed.
    committed: AtomicU64,
    /// The records appended and not known committed, and the view of each.
    held: Mutex<BTreeMap<Lsn, (u64, Vec<u8>)>>,
    /// The bytes and the records appended, to count bytes between positions.
    counted: (AtomicU64, AtomicU64),
}

/// The error of a log that takes no appends.
fn read_only() -> SqlError {
    SqlError::new(
        Code::TransactionState,
        "[EXTENSION] RULES.md D3105: this node holds no claim of its range's log, so it follows and writes nothing",
    )
}

impl ServiceLog {
    /// \[EXTENSION\] The log of `client`'s range, read only until claimed.
    pub fn new(client: Arc<LogClient>) -> ServiceLog {
        ServiceLog {
            client,
            epoch: AtomicU64::new(0),
            nonce: AtomicU64::new(0),
            end: AtomicU64::new(1),
            committed: AtomicU64::new(0),
            held: Mutex::default(),
            counted: (AtomicU64::new(0), AtomicU64::new(0)),
        }
    }

    /// \[EXTENSION\] Its client.
    pub fn client(&self) -> &Arc<LogClient> {
        &self.client
    }

    /// \[EXTENSION\] Claims the range's log for the writer `nonce` taking
    /// clients at `address`, fencing every earlier writer, and gives the
    /// claim's epoch. Its appends are then the writer's.
    ///
    /// # Errors
    ///
    /// As `LogClient::claim`.
    pub fn claim(&self, nonce: u64, address: &str) -> Result<u64> {
        let epoch = self.client.claim(nonce, address)?;
        self.nonce.store(nonce, Ordering::Release);
        self.epoch.store(epoch, Ordering::Release);
        self.end.fetch_max(epoch.saturating_add(1), Ordering::AcqRel);
        self.committed.fetch_max(epoch, Ordering::AcqRel);
        Ok(epoch)
    }

    /// \[EXTENSION\] Lets its claim go, and the records it appended that
    /// were not known committed, as a view change may have replaced them.
    /// It then takes no append until claimed again.
    pub fn forget(&self) {
        self.epoch.store(0, Ordering::Release);
        self.held.lock().unwrap_or_else(PoisonError::into_inner).clear();
        let committed = self.committed.load(Ordering::Acquire);
        self.end.store(committed.saturating_add(1), Ordering::Release);
    }

    /// \[EXTENSION\] The claim its writer holds, 0 if none.
    pub fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }

    /// Notes the group committed through `through`, letting go the records
    /// held before it.
    fn committed_through(&self, through: Lsn) {
        self.committed.fetch_max(through.0, Ordering::AcqRel);
        self.end.fetch_max(through.0.saturating_add(1), Ordering::AcqRel);
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        *held = held.split_off(&Lsn(through.0.saturating_add(1)));
    }

    /// The records from `from`: those committed, read in batches, then the
    /// ones held past them.
    fn records_from(&self, from: Lsn) -> Result<Vec<(Lsn, Vec<u8>)>> {
        let mut out = Vec::new();
        let mut next = from;
        loop {
            let (committed, records) = self.client.read(next, READ_BYTES)?;
            self.committed_through(committed);
            let Some(&(last, _)) = records.last() else { break };
            next = Lsn(last.0.saturating_add(1));
            out.extend(records);
            if next > committed {
                break;
            }
        }
        let after = out.last().map_or(from, |&(last, _)| Lsn(last.0.saturating_add(1)));
        let held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        out.extend(held.range(after..).map(|(at, (_, record))| (*at, record.clone())));
        Ok(out)
    }
}

impl Log for ServiceLog {
    fn capabilities(&self) -> LogCapabilities {
        LogCapabilities { durable: true }
    }

    fn append(&self, record: &[u8]) -> Result<Lsn> {
        let at = self.append_all(&[record.to_vec()])?;
        at.first().copied().ok_or_else(|| SqlError::new(Code::Io, "[EXTENSION] RULES.md D3105: the log service took no record"))
    }

    fn append_all(&self, records: &[Vec<u8>]) -> Result<Vec<Lsn>> {
        let epoch = self.epoch();
        if epoch == 0 {
            return Err(read_only());
        }
        let (view, positions) = self.client.append((epoch, self.nonce.load(Ordering::Acquire)), records)?;
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        for (at, record) in positions.iter().zip(records) {
            held.insert(*at, (view, record.clone()));
            let bytes = u64::try_from(record.len()).unwrap_or(u64::MAX);
            self.counted.0.fetch_add(bytes, Ordering::Relaxed);
            self.counted.1.fetch_add(1, Ordering::Relaxed);
        }
        if let Some(last) = positions.last() {
            self.end.fetch_max(last.0.saturating_add(1), Ordering::AcqRel);
        }
        Ok(positions)
    }

    fn sync(&self, through: Lsn) -> Result<()> {
        if self.committed.load(Ordering::Acquire) >= through.0 {
            return Ok(());
        }
        let view = {
            let held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
            held.range(..=through).next_back().map(|(_, (view, _))| *view)
        };
        let Some(view) = view else {
            return Err(SqlError::new(
                Code::Api,
                format!("[EXTENSION] RULES.md D3105: position {} is no record this log appended", through.0),
            ));
        };
        let committed =
            self.client.sync(through, view).map_err(|e| SqlError::new(Code::Io, e.msg).with_state(SqlState::CONNECTION_FAILURE))?;
        self.committed_through(committed);
        Ok(())
    }

    fn read_from(&self, from: Lsn) -> Records<'_> {
        match self.records_from(from) {
            Ok(records) => Box::new(records.into_iter().map(Ok)),
            Err(e) => Box::new(std::iter::once(Err(e))),
        }
    }

    fn truncate_before(&self, _before: Lsn) -> Result<()> {
        // The service lets records go by its page nodes' floor alone.
        Ok(())
    }

    fn end(&self) -> Lsn {
        Lsn(self.end.load(Ordering::Acquire))
    }

    fn committed(&self) -> Lsn {
        if let Ok(status) = self.client.status() {
            self.committed_through(status.committed);
        }
        Lsn(self.committed.load(Ordering::Acquire))
    }

    fn bytes_between(&self, from: Lsn, to: Lsn) -> u64 {
        let records = self.counted.1.load(Ordering::Relaxed).max(1);
        let each = self.counted.0.load(Ordering::Relaxed).checked_div(records).unwrap_or(0);
        to.0.saturating_sub(from.0).saturating_mul(each)
    }
}

/// \[EXTENSION\] The log storage of a database whose log is a range's in
/// the log service: wherever it is opened, its log is the one given.
pub struct ServiceLogs(pub Arc<ServiceLog>);

impl LogStorage for ServiceLogs {
    fn name(&self) -> &'static str {
        "log service"
    }
    fn open(&self, _place: &StorePlace<'_>) -> Result<Option<OpenedLog>> {
        let log: Arc<dyn Log> = Arc::<ServiceLog>::clone(&self.0);
        Ok(Some(OpenedLog { log, cut: 0 }))
    }
    fn exists(&self, _place: &StorePlace<'_>) -> Result<bool> {
        // No place holds the log, which is the service's, so a place with
        // no catalog is a range new, made there, and not a database whose
        // catalog another storage keeps.
        Ok(false)
    }
    fn create(&self, _place: &StorePlace<'_>) -> Result<Arc<dyn Log>> {
        let log: Arc<dyn Log> = Arc::<ServiceLog>::clone(&self.0);
        Ok(log)
    }
}
