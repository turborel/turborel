//! \[EXTENSION\] (RULES.md D3773) A transaction's branches on the other
//! ranges of its spanning database, kept by the transaction on the node
//! that runs it, its coordinator. Its own range is the anchor, and its
//! branch there is the transaction itself. A branch on another range is
//! opened over a link at the first statement that reads or writes there,
//! as the transaction's user and role at its isolation level, and lives
//! until the transaction ends (`db/rollback/branch/served.rs` serves it).
//! The transaction's end commits or rolls back every branch with it
//! (`txn/spanned.rs`).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use super::link::{BranchLink, Ranger};
use super::wire::{Message, Open};
use crate::error::{Code, Result, SqlError};
use crate::storage::Row;
use crate::value::types::TypeRegistry;

/// \[DESIGN\] How long a node waits for one answer over a range link
/// between two tries of it, as the coordinator does of a branch and a
/// branch of its anchor (`db/rollback/branch/outcome.rs`). A link lost is
/// told by the link itself, within its own timeout.
pub(crate) const LOOK: Duration = Duration::from_millis(100);

/// \[EXTENSION\] A branch of the transaction on another range.
pub struct Branch {
    /// The link to the range's writer, which carries the branch alone.
    pub(crate) link: Box<dyn BranchLink>,
    /// Whether a statement wrote rows there, so it must commit with the
    /// rest, where one that only read may be validated alone.
    pub(crate) wrote: bool,
    /// Its place in the order the transaction opened its branches, which
    /// the ids of its rows name (`span/remote.rs`).
    pub(crate) index: usize,
    /// Whether the statement running was marked there.
    pub(crate) marked: bool,
    /// The changes of the statement running not yet sent, in order.
    pub(crate) queued: Vec<Queued>,
    /// Those changes as a write carries them, one after another, each
    /// from its `Queued::at`.
    pub(crate) wire: Vec<u8>,
    /// How many rows it was sent to insert, which names the next.
    pub(crate) inserts: u64,
    /// The transaction's savepoints it was told of (`saved.rs`).
    pub(crate) known: Vec<u64>,
    /// The savepoints to tell it of before it is next sent work, if they
    /// are not those it knows.
    pub(crate) told: Option<Vec<u64>>,
}

/// \[EXTENSION\] How large a batch to a branch grows before it is sent:
/// its octets and its changes or keys, as CLUSTER.BATCH_BYTES and
/// CLUSTER.BATCH_CHANGES say for the statement running.
#[derive(Debug, Clone, Copy)]
pub struct Batch {
    /// The most octets.
    pub bytes: usize,
    /// The most changes or keys.
    pub changes: usize,
    /// \[DESIGN\] The most octets of rows a statement keeps as it sent them,
    /// for its checks to read with no message (`queued.rs`). They are held
    /// as a change's chosen rows are, apart from any operator's grant, so
    /// MEMORY.WORK_BYTES bounds them as it bounds those
    /// (`settings::held_bytes`, RULES.md D298).
    pub images: usize,
}

impl Batch {
    /// The batch `settings` set, at least one change.
    pub fn of(settings: &crate::settings::Settings) -> Batch {
        let at_least_one = |key| settings.count(key).max(1);
        Batch {
            bytes: at_least_one(crate::settings::CLUSTER_BATCH_BYTES),
            changes: at_least_one(crate::settings::CLUSTER_BATCH_CHANGES),
            images: crate::settings::held_bytes(settings.get(crate::settings::MEMORY_WORK_BYTES)),
        }
    }
}

/// \[EXTENSION\] A change waiting to be sent to a branch.
pub struct Queued {
    /// The table it changes.
    pub(crate) table: crate::catalog::QualifiedName,
    /// The change.
    pub(crate) change: super::wire::Change,
    /// The key of the row it leaves, which routed it.
    pub(crate) key: Vec<u8>,
    /// The id the statement was given for the row, if it inserts one.
    pub(crate) id: Option<crate::storage::RowId>,
    /// How many ranges sent it on already.
    pub(crate) hops: usize,
    /// Where its bytes begin in its branch's `wire`.
    pub(crate) at: usize,
}

/// \[EXTENSION\] What a branch answered a message with: the rows it sent
/// first, if any, and its last answer, never FAILED, which is returned as
/// the error it carries.
pub struct Answered {
    /// The rows of each ROWS before the last answer.
    pub rows: Vec<Row>,
    /// DONE, OPENED, PREPARED or AWAY.
    pub last: Message,
}

impl Branch {
    /// Sends `message` and waits for its answer, reading rows with
    /// `types`.
    ///
    /// # Errors
    ///
    /// The error FAILED carries. SQLCODE -919 if the link is lost or an
    /// answer is malformed.
    pub fn ask(&self, message: &Message, types: &TypeRegistry) -> Result<Answered> {
        self.ask_bytes(message.encode(), types)
    }

    /// As `ask`, of the message `bytes` encode.
    ///
    /// # Errors
    ///
    /// As `ask`.
    pub fn ask_bytes(&self, bytes: Vec<u8>, types: &TypeRegistry) -> Result<Answered> {
        self.link.send(bytes)?;
        self.answer(types)
    }

    /// The answer to the message sent last, reading rows with `types`, so
    /// a message may go to each of several branches before any answer is
    /// read, and they work at once.
    ///
    /// # Errors
    ///
    /// As `ask`.
    pub fn answer(&self, types: &TypeRegistry) -> Result<Answered> {
        let mut rows = Vec::new();
        loop {
            let Some(bytes) = self.link.recv(LOOK)? else { continue };
            match Message::decode(&bytes, types)? {
                Message::Rows(more) => rows.extend(more),
                Message::Failed(e) => return Err(e),
                last @ (Message::Done(_)
                | Message::Opened
                | Message::Prepared(_)
                | Message::Away(..)
                | Message::Decided(_)
                | Message::Refused
                | Message::Handed(_)
                | Message::Defined(..)) => {
                    return Ok(Answered { rows, last });
                }
                other @ (Message::Open(_)
                | Message::Scan(_)
                | Message::Get(..)
                | Message::Write(..)
                | Message::Mark
                | Message::Undo
                | Message::Prepare(..)
                | Message::Commit(_)
                | Message::Abort
                | Message::Fetch(..)
                | Message::Savepoints(_)
                | Message::RollbackTo(_)
                | Message::Outcome(..)
                | Message::AskPrepared(..)
                | Message::AskLearned(_)
                | Message::Hand(_)
                | Message::Define(_)
                | Message::Match(_)
                | Message::Next(..)) => return Err(lost(&format!("a branch answered with {other:?}"))),
            }
        }
    }
}

/// \[EXTENSION\] Every branch a transaction opened on other ranges, by
/// range, and how it reaches them.
pub struct Spanned {
    /// The node's ranges and clock.
    pub(crate) ranger: Arc<dyn Ranger>,
    /// The transaction's name, which every branch and its record carry:
    /// its anchor range and the anchor's clock reading as it opened its
    /// first branch, each eight bytes big-endian, so no two are alike
    /// (RULES.md D3779). Empty until then, as one that opens none needs
    /// none.
    pub(crate) name: Vec<u8>,
    /// What each branch opens with but its name.
    pub(crate) open: Open,
    /// The types its rows are read with.
    pub(crate) types: TypeRegistry,
    /// Its branches, by range.
    pub(crate) branches: BTreeMap<u64, Branch>,
    /// The range of each branch, in the order they opened.
    pub(crate) order: Vec<u64>,
    /// The rows the statement running sent, by id, as it left them, so a
    /// check reads them with no message (`span/queued.rs`).
    pub(crate) images: std::collections::HashMap<crate::storage::RowId, Row>,
    /// The octets of changes whose rows `images` took this statement.
    pub(crate) image_bytes: usize,
    /// The ids of rows that moved, to their ids now: a row whose key took
    /// it to another range, or sent where a range said it holds no longer.
    pub(crate) moved: std::collections::HashMap<crate::storage::RowId, crate::storage::RowId>,
    /// How large a write to a branch grows before it is sent.
    pub(crate) batch: Batch,
    /// The transaction's savepoints, oldest first (`saved.rs`).
    pub(crate) savepoints: Vec<super::saved::Point>,
    /// Whether it is a hand-off's, whose branches write the keys handed
    /// whatever their ranges' bounds (RULES.md D3789).
    pub(crate) handing: bool,
}

impl Spanned {
    /// The branches of a transaction that opens them as `open` says, on
    /// the ranges `ranger` reaches, none open yet, its writes sent in
    /// batches as `batch` says.
    pub fn new(ranger: Arc<dyn Ranger>, open: Open, (types, batch): (TypeRegistry, Batch)) -> Spanned {
        Spanned {
            ranger,
            open,
            name: Vec::new(),
            types,
            branches: BTreeMap::new(),
            order: Vec::new(),
            images: std::collections::HashMap::new(),
            image_bytes: 0,
            moved: std::collections::HashMap::new(),
            batch,
            savepoints: Vec::new(),
            handing: false,
        }
    }

    /// The branch on `range`, opened if it is not yet.
    ///
    /// # Errors
    ///
    /// SQLCODE -919 if no writer of `range` can be reached; the error the
    /// writer refused the branch with.
    pub fn branch(&mut self, range: u64) -> Result<&mut Branch> {
        if !self.branches.contains_key(&range) {
            if self.name.is_empty() {
                self.name = [self.ranger.own().to_be_bytes(), self.ranger.now().to_be_bytes()].concat();
                self.open.name.clone_from(&self.name);
            }
            let link = self.ranger.open(range)?;
            let told = (!self.savepoints.is_empty()).then(|| self.savepoint_ids());
            let (queued, wire, known) = (Vec::new(), Vec::new(), Vec::new());
            let branch = Branch { link, wrote: false, index: self.order.len(), marked: false, queued, wire, inserts: 0, known, told };
            let open = Open { seen: self.ranger.now(), ..self.open.clone() };
            let first = if self.handing { Message::Hand(super::wire::Hand::Begin(open)) } else { Message::Open(open) };
            branch.ask(&first, &self.types)?;
            self.branches.insert(range, branch);
            self.order.push(range);
        }
        self.branches.get_mut(&range).ok_or_else(|| lost("a branch opened is gone"))
    }
}

/// A link's failure, SQLCODE -919.
pub(crate) fn lost(what: &str) -> SqlError {
    SqlError::new(Code::Connection, format!("[EXTENSION] RULES.md D3788: {what}"))
}
