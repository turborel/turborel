//! \[EXTENSION\] Transactions over a cluster's ranges, as SQL on one
//! connection (RULES.md D3792, D3108, D3109). A spanning database is the
//! ranges of a cluster linked by their bounds into one space of keys,
//! every range holding the whole catalog and the rows whose keys fall in
//! its bounds. The node a session reached runs its statements and
//! coordinates its transactions over every range they reach, committing
//! each on every range or on none (RULES.md D3773, D3776, D3777). So a
//! client of the ranges is a client of any node, and coordinates nothing.
//!
//! `Ranges` keeps its keys and values in the table KV of the schema it
//! names, RANGES unless told (`ranges/sql.rs`). A transaction begun reads
//! each key by a SELECT at SERIALIZABLE, holds its writes, and at its
//! commit writes each by an UPDATE, or an INSERT for a key with no row,
//! then commits. Holding the writes to the commit keeps a transaction's
//! row locks for the length of one request, so many transactions driven
//! from one thread never wait on each other. Its connection is any
//! node's, as an `Open` makes it, and `at` makes one that reaches a
//! range's writer through any node, for a client that would have its
//! transactions coordinated where their keys mostly lie. A connection is
//! kept for the next transaction once one ends on it.
//!
//! Splits and merges of ranges are calls of this client until the server
//! moves keys itself (`ranges/moves.rs`). They reach each range's writer
//! by a `Connect`, and move the rows of KV between the ranges' databases
//! by the bounds each keeps in BOUNDS of the client's schema (RULES.md
//! D3612 to D3618).

mod bounds;
mod moves;
mod patience;
mod sql;
mod through;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use crate::Failure;
use crate::agent::Connected;

pub use bounds::{Bounds, State};
pub use moves::{DEFAULT_BATCH_BYTES, MOST_BATCH_BYTES};
pub use sql::SCHEMA_DEFAULT;
#[cfg(feature = "tls")]
pub use through::secured;
pub use through::{Proof, Reach, in_the_clear, through};

/// \[EXTENSION\] Why a transaction over ranges failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RangeError {
    /// It conflicted with another, which may go on, and is rolled back:
    /// run it again (SQLSTATE 40001).
    Conflict(String),
    /// Its commit was asked and no answer came, so it may have committed.
    Unknown(String),
    /// A node failed it, as told.
    Failed(Failure),
}

impl std::fmt::Display for RangeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RangeError::Conflict(why) => write!(f, "[EXTENSION] RULES.md D3792: serialization failure (40001): {why}"),
            RangeError::Unknown(why) => write!(f, "[EXTENSION] RULES.md D3792: the commit's outcome is unknown: {why}"),
            RangeError::Failed(failure) => write!(f, "{} ({}): {}", failure.sqlstate, failure.sqlcode, failure.message),
        }
    }
}

/// \[EXTENSION\] A transaction over ranges' outcome.
pub type Result<T> = std::result::Result<T, RangeError>;

/// \[EXTENSION\] What connects to a node of the cluster, any node, which
/// runs a transaction's statements over every range they reach.
pub type Open = Arc<dyn Fn() -> crate::connection::Result<Connected> + Send + Sync>;

/// \[EXTENSION\] What connects to the writer of a range, given its number.
pub type Connect = Arc<dyn Fn(u64) -> crate::connection::Result<Connected> + Send + Sync>;

/// \[EXTENSION\] An `Open` that reaches range `range`'s writer by
/// `connect`, as `through` makes one, so each transaction is coordinated
/// there.
pub fn at(connect: Connect, range: u64) -> Open {
    Arc::new(move || connect(range))
}

/// A connection to one range's writer, opened when first needed.
type Link = Arc<Mutex<Option<Connected>>>;

/// \[EXTENSION\] A client of a cluster's ranges.
pub struct Ranges {
    open: Open,
    schema: String,
    /// Connections a transaction ended on, for the next.
    idle: Mutex<Vec<Connected>>,
    /// What reaches each range's writer, for the moves.
    connect: Option<Connect>,
    /// A connection to each range's writer, made as first needed by a move.
    links: Mutex<BTreeMap<u64, Link>>,
    /// How long a step of a move waits on another before it is refused
    /// (RULES.md D3924).
    wait: Duration,
    /// The most bytes of rows a move copies in one statement (RULES.md
    /// D3925).
    batch_bytes: usize,
}

/// \[EXTENSION\] A transaction over ranges, begun.
pub struct Txn {
    ranges: Arc<Ranges>,
    /// Its connection, once a statement was run, its transaction begun.
    held: Option<Connected>,
    /// The writes held, by key.
    writes: BTreeMap<String, String>,
}

impl Ranges {
    /// \[EXTENSION\] A client of ranges whose transactions run on the
    /// connections `open` makes, its keys and values in the schema
    /// `schema`.
    pub fn new(open: Open, schema: &str) -> Ranges {
        Ranges {
            open,
            schema: schema.to_owned(),
            idle: Mutex::default(),
            connect: None,
            links: Mutex::default(),
            wait: Duration::ZERO,
            batch_bytes: DEFAULT_BATCH_BYTES,
        }
    }

    /// \[EXTENSION\] The client, its moves reaching each range's writer by
    /// `connect` and each step of one waiting on others for `wait` at most
    /// (RULES.md D3924). Past it a step is refused as a conflict, SQLSTATE
    /// 40001, to be run again. Zero tries each once.
    #[must_use]
    pub fn reaching(self, connect: Connect, wait: Duration) -> Ranges {
        Ranges { connect: Some(connect), wait, ..self }
    }

    /// \[EXTENSION\] The client, its moves copying at most `bytes` of rows
    /// in one statement (RULES.md D3925). A larger batch moves keys in
    /// fewer statements, and a smaller one holds back steps on the keys
    /// moved for less time.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if `bytes` is 0 or past `MOST_BATCH_BYTES`.
    pub fn batched(self, bytes: usize) -> Result<Ranges> {
        let bytes = moves::batch_bytes(bytes)?;
        Ok(Ranges { batch_bytes: bytes, ..self })
    }

    /// \[EXTENSION\] Makes KV, and its schema, if they are not there. On a
    /// spanning database the definition is made on every range.
    ///
    /// # Errors
    ///
    /// As the node fails the definitions.
    pub fn prepare(&self) -> Result<()> {
        let mut c = self.take()?;
        sql::define(&mut c, &self.schema)?;
        self.keep(c);
        Ok(())
    }

    /// \[EXTENSION\] Begins a transaction. It connects at its first
    /// statement.
    pub fn begin(self: &Arc<Self>) -> Txn {
        Txn { ranges: Arc::clone(self), held: None, writes: BTreeMap::new() }
    }

    /// A connection kept, or a new one.
    fn take(&self) -> Result<Connected> {
        let kept = self.idle.lock().unwrap_or_else(PoisonError::into_inner).pop();
        match kept {
            Some(c) => Ok(c),
            None => (self.open)().map_err(RangeError::Failed),
        }
    }

    /// Keeps `c`, no transaction open on it, for the next.
    fn keep(&self, c: Connected) {
        self.idle.lock().unwrap_or_else(PoisonError::into_inner).push(c);
    }
}

impl Txn {
    /// Its connection, its transaction begun at SERIALIZABLE if this is
    /// its first statement.
    fn connection(&mut self) -> Result<&mut Connected> {
        if self.held.is_none() {
            let mut c = self.ranges.take()?;
            sql::begin(&mut c)?;
            self.held = Some(c);
        }
        self.held.as_mut().ok_or_else(|| sql::lost("no connection"))
    }

    /// Lets its connection go, its transaction rolled back first unless
    /// it ended, and kept for the next if it is fit for one.
    fn let_go(&mut self, ended: bool) {
        if let Some(mut c) = self.held.take() {
            if ended || sql::run(&mut c, "ROLLBACK").is_ok() {
                self.ranges.keep(c);
            }
        }
    }

    /// `outcome`, the connection let go if it failed, as the transaction
    /// is rolled back.
    fn failing<T>(&mut self, outcome: Result<T>) -> Result<T> {
        if outcome.is_err() {
            self.let_go(false);
        }
        outcome
    }

    /// \[EXTENSION\] The value of `key`, none if it holds none: its own
    /// write if it wrote one, else what the key holds as the transaction
    /// reads it.
    ///
    /// # Errors
    ///
    /// `RangeError::Conflict` if it conflicts with another, rolled back;
    /// as the node fails it, rolled back.
    pub fn get(&mut self, key: &str) -> Result<Option<String>> {
        if let Some(value) = self.writes.get(key) {
            return Ok(Some(value.clone()));
        }
        let schema = self.ranges.schema.clone();
        let got = self.connection().and_then(|c| sql::get(c, &schema, key));
        self.failing(got)
    }

    /// \[EXTENSION\] Writes `value` to `key`, held until the commit.
    pub fn put(&mut self, key: &str, value: &str) {
        self.writes.insert(key.to_owned(), value.to_owned());
    }

    /// \[EXTENSION\] Commits it: its writes are written and it commits, on
    /// every range they reach or on none.
    ///
    /// # Errors
    ///
    /// `RangeError::Conflict` if it is refused, rolled back;
    /// `RangeError::Unknown` if the commit was asked and no answer came;
    /// as the node fails it, rolled back.
    pub fn commit(mut self) -> Result<()> {
        if self.held.is_none() && self.writes.is_empty() {
            return Ok(());
        }
        let (schema, writes) = (self.ranges.schema.clone(), std::mem::take(&mut self.writes));
        let written = self.connection().and_then(|c| writes.iter().try_for_each(|(k, v)| sql::put(c, &schema, (k, v))));
        self.failing(written)?;
        let committed = self.connection().and_then(sql::commit);
        match committed {
            Ok(()) => self.let_go(true),
            // The connection was lost, and with it any use of it.
            Err(RangeError::Unknown(_)) => self.held = None,
            Err(RangeError::Conflict(_) | RangeError::Failed(_)) => self.let_go(false),
        }
        committed
    }

    /// \[EXTENSION\] Rolls it back, as dropping it does.
    pub fn rollback(mut self) {
        self.writes.clear();
        self.let_go(false);
    }
}

impl Drop for Txn {
    /// A transaction dropped unended is rolled back. A rollback that fails
    /// drops the connection, which ends the transaction as surely.
    fn drop(&mut self) {
        self.let_go(false);
    }
}
