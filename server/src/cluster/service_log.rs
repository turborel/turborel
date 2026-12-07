//! \[EXTENSION\] A range's log as the log service keeps it, the log of a
//! database on a page node or a compute node (RULES.md D3105). Its records
//! are the group's committed records, read through the client in batches.
//! It takes appends only once its writer holds a claim (`claim`). A page
//! node's never does, and follows. Each append is one request, and a sync
//! waits for the group to commit it.
//!
//! A position is the group's, so the positions of its records skip those
//! of the service's own records, a claim or a floor. Positions only rise,
//! as the log's contract asks. The records its writer appended and the
//! group has not yet committed are held here, so a read of the log sees
//! them.
//!
//! A record is known committed by an answer to a sync naming the view it
//! was appended in, from the primary of that view (RULES.md D3102). That
//! the group committed past its position says nothing, as a later view
//! may hold another's record there, so each record's view and bytes are
//! kept until it is known committed, whatever the group is known
//! committed through. A sync the primary of a later view refuses, as the
//! record's view ended, is settled from the log (`service_log/settle.rs`):
//! the record is committed if it stands at its position in the log read
//! through a fence, and is otherwise in doubt, so the database then takes
//! no change until it is opened again (RULES.md D25).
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
use turborel_replication::service::VIEW_ENDED;

use super::client::LogClient;

mod settle;

/// \[EXTENSION\] A range's log, kept by the log service.
pub struct ServiceLog {
    client: Arc<LogClient>,
    /// The claim its writer holds, 0 if none.
    epoch: AtomicU64,
    /// The nonce of its writer, as its claim names it.
    nonce: AtomicU64,
    /// Where its writer takes clients and range links, as its claim
    /// names them.
    address: Mutex<(String, String)>,
    /// The position after the last record it knows.
    end: AtomicU64,
    /// Through where it knows the group committed.
    committed: AtomicU64,
    /// The records appended and not known committed, and the view of each.
    held: Mutex<BTreeMap<Lsn, (u64, Vec<u8>)>>,
    /// The bytes and the records appended, to count bytes between positions.
    counted: (AtomicU64, AtomicU64),
    /// The records appended not yet known synced, each with its view.
    unsynced: Mutex<Unsynced>,
    /// The position from which every record is in doubt, as an append's
    /// lost answer could not be settled, 0 if none (RULES.md D3115).
    doubt: AtomicU64,
}

/// The records a writer appended, by position, each with the view it was
/// appended in and whether a sync of that view answered it committed.
#[derive(Default)]
pub(super) struct Unsynced {
    /// The records past `floor`, by position.
    pub(super) records: BTreeMap<Lsn, (u64, bool)>,
    /// Through where every record appended is known synced.
    pub(super) floor: Lsn,
}

impl Unsynced {
    /// Notes a sync of view `view` answered committed through `at`: each
    /// record of that view through it is committed, as the primary of a
    /// view replaces none of its own. Those of other views stay as they
    /// were. The records known synced from the first are let go.
    pub(super) fn synced(&mut self, view: u64, at: Lsn) {
        for (_, (of, done)) in self.records.range_mut(..=at) {
            if *of == view {
                *done = true;
            }
        }
        while let Some(entry) = self.records.first_entry() {
            if !entry.get().1 {
                break;
            }
            self.floor = *entry.key();
            entry.remove();
        }
    }

    /// The syncs that settle every record through `through`: for each
    /// view with a record not known synced, the last such record of it,
    /// in the order appended. None if `through` is no record appended.
    pub(super) fn asks(&self, through: Lsn) -> Option<Vec<(Lsn, u64)>> {
        if through > self.floor && !self.records.contains_key(&through) {
            return None;
        }
        let mut asks: Vec<(Lsn, u64)> = Vec::new();
        for (&at, &(view, done)) in self.records.range(..=through) {
            if done {
                continue;
            }
            asks.retain(|&(_, of)| of != view);
            asks.push((at, view));
        }
        asks.sort_unstable();
        Some(asks)
    }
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
            address: Mutex::default(),
            end: AtomicU64::new(1),
            committed: AtomicU64::new(0),
            held: Mutex::default(),
            counted: (AtomicU64::new(0), AtomicU64::new(0)),
            unsynced: Mutex::default(),
            doubt: AtomicU64::new(0),
        }
    }

    /// \[EXTENSION\] Its client.
    pub fn client(&self) -> &Arc<LogClient> {
        &self.client
    }

    /// \[EXTENSION\] Claims the range's log for the writer `nonce` taking
    /// clients at `address` and range links at `link`, fencing every
    /// earlier writer, and gives the
    /// claim's epoch. Its appends are then the writer's.
    ///
    /// # Errors
    ///
    /// As `LogClient::claim`.
    pub fn claim(&self, nonce: u64, (address, link): (&str, &str)) -> Result<u64> {
        let epoch = self.client.claim(nonce, (address, link))?;
        self.nonce.store(nonce, Ordering::Release);
        self.doubt.store(0, Ordering::Release);
        *self.address.lock().unwrap_or_else(PoisonError::into_inner) = (address.to_owned(), link.to_owned());
        self.epoch.store(epoch, Ordering::Release);
        self.end.fetch_max(epoch.saturating_add(1), Ordering::AcqRel);
        self.committed.fetch_max(epoch, Ordering::AcqRel);
        // Every record before the claim, committed with it, is settled.
        *self.unsynced.lock().unwrap_or_else(PoisonError::into_inner) = Unsynced { records: BTreeMap::new(), floor: Lsn(epoch) };
        Ok(epoch)
    }

    /// \[EXTENSION\] Lets its claim go, and the records it appended that
    /// were not known committed, as a view change may have replaced them.
    /// It then takes no append until claimed again.
    pub fn forget(&self) {
        self.epoch.store(0, Ordering::Release);
        self.doubt.store(0, Ordering::Release);
        self.held.lock().unwrap_or_else(PoisonError::into_inner).clear();
        self.unsynced.lock().unwrap_or_else(PoisonError::into_inner).records.clear();
        let committed = self.committed.load(Ordering::Acquire);
        self.end.store(committed.saturating_add(1), Ordering::Release);
    }

    /// \[EXTENSION\] The claim its writer holds, 0 if none.
    pub fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }

    /// \[EXTENSION\] Through where it knows the group committed, asking
    /// no log node, as INFORMATION_SCHEMA.CLUSTER_RANGES shows it (RULES.md
    /// D3552).
    pub fn known_committed(&self) -> Lsn {
        Lsn(self.committed.load(Ordering::Acquire))
    }

    /// Notes the group committed through `through`, letting go the records
    /// held before it but those not yet known committed, whose bytes settle
    /// a sync of a view that ended (RULES.md D3102).
    fn committed_through(&self, through: Lsn) {
        self.committed.fetch_max(through.0, Ordering::AcqRel);
        self.end.fetch_max(through.0.saturating_add(1), Ordering::AcqRel);
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        let mut after = held.split_off(&Lsn(through.0.saturating_add(1)));
        if !held.is_empty() {
            let unsynced = self.unsynced.lock().unwrap_or_else(PoisonError::into_inner);
            held.retain(|at, _| unsynced.records.get(at).is_some_and(|&(_, done)| !done));
        }
        after.append(&mut held);
        *held = after;
    }

    /// The records from `from`: those committed, read in batches, then the
    /// ones held past them.
    fn records_from(&self, from: Lsn) -> Result<Vec<(Lsn, Vec<u8>)>> {
        let mut out = Vec::new();
        let mut next = from;
        loop {
            let (committed, records) = self.client.read_next(next)?;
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
        let from = Lsn(self.end.load(Ordering::Acquire));
        let (view, positions) = match self.client.append((epoch, self.nonce.load(Ordering::Acquire)), records) {
            Ok(appended) => appended,
            // An answer lost leaves the append unknown until settled.
            Err(e) => {
                return if e.state == Some(SqlState::TRANSACTION_RESOLUTION_UNKNOWN) { self.settled(from, records, e) } else { Err(e) };
            }
        };
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        let mut unsynced = self.unsynced.lock().unwrap_or_else(PoisonError::into_inner);
        for (at, record) in positions.iter().zip(records) {
            held.insert(*at, (view, record.clone()));
            unsynced.records.insert(*at, (view, false));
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
        // A log never claimed, a page node's, holds only records its group
        // committed, so a sync through one it read is done, as a copy made
        // from it asks (RULES.md D3730). One claimed once is a writer's,
        // whose records the group's position says nothing of (D3102).
        if self.nonce.load(Ordering::Acquire) == 0 {
            return if through.0 <= self.committed.load(Ordering::Acquire) { Ok(()) } else { Err(read_only()) };
        }
        // Each record is known committed only by a sync of its own view,
        // never by the group's committed position alone (RULES.md D3102),
        // so a record of a view that ended leaves the sync in doubt.
        self.settles(through)?;
        let asks = self.unsynced.lock().unwrap_or_else(PoisonError::into_inner).asks(through);
        let Some(asks) = asks else {
            return Err(SqlError::new(
                Code::Api,
                format!("[EXTENSION] RULES.md D3105: position {} is no record this log appended", through.0),
            ));
        };
        for (at, view) in asks {
            // A record of a view that ended is committed if it stands at
            // its position in the log read through a fence (RULES.md D3102).
            let synced = self.client.sync(at, view).or_else(|e| {
                if !e.msg.contains(VIEW_ENDED) {
                    return Err(e);
                }
                match self.view_settled(view, at) {
                    Ok(Some(fence)) => Ok(fence),
                    Ok(None) | Err(_) => Err(e),
                }
            });
            // As a connection lost, so each change the database refuses
            // after is told so too, and its client connects again.
            let committed = synced.map_err(|e| SqlError::new(Code::Connection, e.msg).with_state(SqlState::CONNECTION_FAILURE))?;
            self.unsynced.lock().unwrap_or_else(PoisonError::into_inner).synced(view, committed);
            self.committed_through(committed);
        }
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
