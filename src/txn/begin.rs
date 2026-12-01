//! \[DESIGN\] How a transaction begins (RULES.md D844). A begin writes
//! nothing that transactions on other threads share, but its id and its
//! snapshot. A session keeps one `Origin`, which holds the coordinator, the
//! log and where undo entries spill. So a begin takes one reference to that
//! origin, whose count only the session's thread writes. Its id is given on
//! its thread's stripe (`clock.rs`). So the registries it enters by id, its
//! snapshot's stripe, its end (`row_waits.rs`) and its stop (`stop.rs`),
//! are its thread's shards.

use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Mutex, OnceLock};

use super::undo::{UndoLog, UndoSpace};
use super::{Beginning, Reading, Timestamp, Transactions, TxId, TxState, Txn};
use crate::files::Registry;
use crate::log::Log;
use crate::sync::lock_builtin;

/// What a transaction begins from. It holds the coordinator, the log its
/// changes and its end are written to, if any, where its undo entries
/// spill, and the files whose room its writes to the log are admitted by
/// (RULES.md D1482), if they are kept.
pub(crate) struct Origin {
    pub(super) shared: Arc<Transactions>,
    pub(super) log: Option<Arc<dyn Log>>,
    space: Arc<UndoSpace>,
    room: Option<Arc<Registry>>,
}

impl Origin {
    /// The origin of `shared`'s transactions, logging to `log`, spilling in
    /// `space`.
    pub(crate) fn new(shared: &Arc<Transactions>, log: Option<&Arc<dyn Log>>, space: UndoSpace) -> Origin {
        Origin { shared: Arc::clone(shared), log: log.map(Arc::clone), space: Arc::new(space), room: None }
    }

    /// It, its transactions' writes to the log admitted by the room
    /// `files` leave (RULES.md D1482).
    pub(crate) fn admitted_by(self, files: &Arc<Registry>) -> Origin {
        Origin { room: Some(Arc::clone(files)), ..self }
    }

    /// The files whose room its transactions' writes are admitted by.
    pub(super) fn room(&self) -> Option<&Registry> {
        self.room.as_deref()
    }

    /// Whether it is of `shared`'s transactions, logging to `log`. A session
    /// keeps it across the snapshots it takes while none of them changes
    /// these or its space (`State::origin`).
    pub(crate) fn is_of(&self, shared: &Arc<Transactions>, log: Option<&Arc<dyn Log>>) -> bool {
        let same_log = match (&self.log, log) {
            (Some(mine), Some(theirs)) => Arc::ptr_eq(mine, theirs),
            (None, None) => true,
            (Some(_), None) | (None, Some(_)) => false,
        };
        Arc::ptr_eq(&self.shared, shared) && same_log
    }

    /// Where its transactions' undo entries spill.
    pub(crate) fn space(&self) -> &UndoSpace {
        &self.space
    }

    /// [X3.135-1986 §7.3 GR2a] A transaction is effectively initiated. Its
    /// id is new and later than every one before it. The 2^58 ids cannot
    /// run out in practice. Its snapshot is the durable timestamp then. Its changes
    /// and its end go to the log, if there is one (RULES.md D25). Its undo
    /// entries spill in the origin's space.
    pub(crate) fn begin(self: &Arc<Self>, beginning: Beginning) -> Txn {
        let (id, snapshot) = self.shared.clock.begin();
        self.made(id, snapshot, beginning)
    }

    /// \[DESIGN\] A transaction reading at `snapshot`, a snapshot taken on
    /// another member of its group or earlier here, as `begin` begins one
    /// at the durable timestamp (RULES.md D1505). It reads at that one
    /// snapshot, whatever `reading` says of its statements, and changes
    /// nothing, so a commit of a change it made is refused (SQLCODE -913).
    /// It is none if a horizon given was past `snapshot`, as what it would
    /// read there may be collected.
    pub(crate) fn begin_at(self: &Arc<Self>, snapshot: Timestamp, (lock_wait, _, stop): Beginning) -> Option<Txn> {
        let id = self.shared.clock.begin_at(snapshot)?;
        let txn = self.made(id, snapshot, (lock_wait, Reading::Snapshot, stop));
        lock_builtin(&txn.state).doomed = Some("it reads at a snapshot given it, so it changes nothing");
        Some(txn)
    }

    /// Transaction `id`, at `snapshot`, made and registered.
    fn made(self: &Arc<Self>, id: TxId, snapshot: Timestamp, (lock_wait, reading, stop): Beginning) -> Txn {
        let shared = &self.shared;
        shared.stops.insert(id, Arc::clone(&stop));
        stop.reads_at(id, snapshot);
        shared.ends.begin(id);
        Txn {
            id,
            snapshot: AtomicU64::new(snapshot),
            reading,
            checking: AtomicBool::new(false),
            lock_wait,
            sync_commit: AtomicBool::new(true),
            open: AtomicBool::new(true),
            origin: Arc::clone(self),
            state: Mutex::new(TxState { undo: UndoLog::new(Arc::clone(&self.space)), ..TxState::default() }),
            running: Arc::new(Mutex::new(None)),
            stop,
            stamp: OnceLock::new(),
            pending: OnceLock::new(),
            depends: AtomicU64::new(0),
        }
    }
}

#[cfg(test)]
impl Transactions {
    /// A transaction of these, begun as a session's would be from an origin
    /// of its own. It is for tests.
    pub(super) fn begin(self: &Arc<Self>, log: Option<&Arc<dyn Log>>, beginning: Beginning, space: UndoSpace) -> Txn {
        Arc::new(Origin::new(self, log, space)).begin(beginning)
    }
}
