//! \[EXTENSION\] Transactions over ranges (RULES.md D3108, D3109). A
//! cluster's ranges each have their own writer, a compute node, so writes
//! to different ranges commit on different nodes. A transaction over
//! several ranges is coordinated here, by its client, as the cluster's
//! chapter of `doc/internals` lays out.
//!
//! Each range keeps a space of keys, the table KV of the schema the client
//! names, and the transaction records of the transactions anchored there,
//! the table TXNS (`ranges/steps.rs`). A key holds its committed value,
//! the timestamp of the transaction that wrote it, the highest timestamp
//! it was read at, and at most one intent, a prepared write. Each step on
//! a range is one SERIALIZABLE transaction of that range's database.
//!
//! A transaction takes a timestamp `c` from the client's hybrid clock,
//! which is past every timestamp the client has seen. It reads each key at
//! `c`: a key written at a later timestamp refuses the read, and the read
//! raises the key's read timestamp to `c`. An intent of another
//! transaction at or before `c` is resolved first, by its transaction
//! record. Writes are held by the client. At commit, its anchor range, the
//! first written, records it PENDING. Each written range then prepares it
//! at `c`, writing its intents, which only a timestamp past the key's
//! write and read timestamps may. If a range has read a key past `c`, the
//! transaction is pushed: `c` moves past it, every key read is read again
//! at the new `c`, and if each holds what was read, the ranges prepare
//! again. Else the transaction is refused with a serialization failure,
//! SQLSTATE 40001. Then the anchor records it COMMITTED at `c`, and the
//! client is answered. The intents are resolved after, and any reader that
//! meets one resolves it by the anchor's record. A record PENDING past
//! its deadline is aborted by the first reader that meets it, so a
//! coordinator's death blocks no one for longer, and only the anchor
//! decides. So every transaction committed is serializable in the order of
//! its timestamp: a conflict on a key of any range orders the two
//! transactions as their timestamps do, or one of them is refused.
//!
//! A range may keep bounds, the keys it holds (`ranges/bounds.rs`), and a
//! step on a key it does not hold is sent on toward the range that does
//! (`ranges/route.rs`, RULES.md D3612, D3613). So keys move between
//! ranges while transactions run, a range split in two or two merged in
//! one (`ranges/moves.rs`, D3614, D3615), and `through` reaches each
//! range's writer through any node of a cluster, which sends it on to the
//! writer (D3610).
//!
//! A step that waits on another, an intent still pending, a range whose
//! keys move or a push, tries again with doubling waits until the
//! client's wait limit, its record deadline unless `waiting` says
//! (`ranges/patience.rs`, RULES.md D3924).

mod bounds;
mod moves;
mod patience;
mod route;
mod steps;
mod through;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::Failure;
use crate::agent::Connected;
use bounds::{Away, Placed};
use patience::Patience;

pub use bounds::{Bounds, State};
pub use moves::{DEFAULT_BATCH_BYTES, MOST_BATCH_BYTES};
pub use steps::{SCHEMA_DEFAULT, Status};
#[cfg(feature = "tls")]
pub use through::secured;
pub use through::{Proof, Reach, in_the_clear, through};

/// \[DESIGN\] The bits of a timestamp below its microseconds that name the
/// client, so no two clients take one timestamp.
const CLIENT_BITS: u32 = 10;
/// The step between two timestamps of one client.
const CLIENT_SPAN: u64 = 1 << CLIENT_BITS;
/// The bits of a client's number in its timestamps.
const CLIENT_MASK: u64 = CLIENT_SPAN - 1;

/// What one preparation of every range written came to.
enum Pass {
    /// Every range is prepared.
    Prepared,
    /// A range read a key written past the timestamp, at most at this one.
    Past(u64),
    /// A key was another range's, so the writes are prepared again.
    Sent,
}

/// \[EXTENSION\] Why a transaction over ranges failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RangeError {
    /// It conflicted with another, which may go on, and is rolled back:
    /// run it again (SQLSTATE 40001).
    Conflict(String),
    /// Its commit was asked and no answer came, so it may have committed.
    Unknown(String),
    /// A range's node failed it, as told.
    Failed(Failure),
}

impl std::fmt::Display for RangeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RangeError::Conflict(why) => write!(f, "[EXTENSION] RULES.md D3109: serialization failure (40001): {why}"),
            RangeError::Unknown(why) => write!(f, "[EXTENSION] RULES.md D3109: the commit's outcome is unknown: {why}"),
            RangeError::Failed(failure) => write!(f, "{} ({}): {}", failure.sqlstate, failure.sqlcode, failure.message),
        }
    }
}

/// \[EXTENSION\] A transaction over ranges' outcome.
pub type Result<T> = std::result::Result<T, RangeError>;

/// \[EXTENSION\] What connects to the writer of a range, given its number.
pub type Connect = Arc<dyn Fn(u64) -> crate::connection::Result<Connected> + Send + Sync>;

/// \[EXTENSION\] What says which range holds a key.
pub type Route = Arc<dyn Fn(&str) -> u64 + Send + Sync>;

/// A connection to one range's writer, opened when first needed.
type Link = Arc<Mutex<Option<Connected>>>;

/// \[EXTENSION\] A client of a cluster's ranges.
pub struct Ranges {
    connect: Connect,
    route: Route,
    schema: String,
    /// A connection to each range's writer, made as first needed.
    links: Mutex<BTreeMap<u64, Link>>,
    /// The last timestamp taken or seen.
    clock: AtomicU64,
    /// The client's number in its timestamps.
    me: u64,
    /// How long a transaction record stays PENDING before a reader may
    /// abort it.
    deadline: Duration,
    /// How long a step waits on another before it is refused (RULES.md
    /// D3924).
    wait: Duration,
    /// The most bytes of rows a move copies in one statement (RULES.md
    /// D3925).
    batch_bytes: usize,
    /// Transactions begun, for their names.
    begun: AtomicU64,
    /// What it has learned of the ranges' bounds.
    learned: Mutex<route::Learned>,
}

/// \[EXTENSION\] A transaction over ranges, begun.
pub struct Txn {
    ranges: Arc<Ranges>,
    name: String,
    at: u64,
    /// The keys read, each with what it held.
    read: BTreeMap<String, Option<String>>,
    /// The writes held, by key.
    writes: BTreeMap<String, String>,
    /// The range of the first key written, its anchor, until the anchor
    /// records it, and then the range that did.
    anchor: Option<u64>,
    /// Whether it is prepared.
    prepared: bool,
}

/// \[DESIGN\] The start of the clock's count, 2026-01-01 UTC in seconds
/// of the Unix epoch, so a timestamp with its client bits keeps within the
/// eighteen digits of a BIGINT for three decades.
const CLOCK_EPOCH: Duration = Duration::from_secs(1_767_225_600);

/// The microseconds since the clock's epoch, now.
fn micros() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().saturating_sub(CLOCK_EPOCH);
    u64::try_from(since.as_micros()).unwrap_or(u64::MAX)
}

impl Ranges {
    /// \[EXTENSION\] A client of ranges connected by `connect`, each key's
    /// range said by `route`, its spaces in the schema `schema`, its
    /// transactions' records PENDING for `deadline` at most. `me` names
    /// the client in its timestamps, and should differ between clients.
    ///
    /// Its steps wait on others for `deadline` too, unless `waiting` says
    /// another (RULES.md D3924). An intent met is resolved within its
    /// record's deadline at most, as the first reader past it aborts the
    /// record, so with the clients of a cluster made with one deadline a
    /// wait as long ends every wait that can end, and a shorter one would
    /// refuse transactions that would go on. Its moves copy
    /// `DEFAULT_BATCH_BYTES` at a time, unless `batched` says.
    pub fn new(connect: Connect, route: Route, schema: &str, (me, deadline): (u64, Duration)) -> Ranges {
        let me = me & CLIENT_MASK;
        let (links, clock, begun) = (Mutex::default(), AtomicU64::new(0), AtomicU64::new(0));
        let (wait, batch_bytes) = (deadline, DEFAULT_BATCH_BYTES);
        Ranges {
            connect,
            route,
            schema: schema.to_owned(),
            links,
            clock,
            me,
            deadline,
            wait,
            batch_bytes,
            begun,
            learned: Mutex::default(),
        }
    }

    /// \[EXTENSION\] The client, its steps waiting on others for `wait` at
    /// most (RULES.md D3924): an intent still pending, a range whose keys
    /// move, a transaction pushed again and again, the anchor's answer
    /// lost. Past it the step is refused as a conflict, SQLSTATE 40001, to
    /// be run again, or the commit's outcome is unknown. Zero tries each
    /// once.
    #[must_use]
    pub fn waiting(self, wait: Duration) -> Ranges {
        Ranges { wait, ..self }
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

    /// The next timestamp, past every one taken or seen.
    fn tick(&self) -> u64 {
        let now = micros().checked_shl(CLIENT_BITS).unwrap_or(u64::MAX) | self.me;
        let mut last = self.clock.load(Ordering::Acquire);
        loop {
            let next = now.max(last.saturating_add(CLIENT_SPAN) | self.me);
            match self.clock.compare_exchange_weak(last, next, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => return next,
                Err(seen) => last = seen,
            }
        }
    }

    /// Notes a timestamp seen, so the next taken is past it.
    fn saw(&self, at: u64) {
        self.clock.fetch_max(at, Ordering::AcqRel);
    }

    /// \[EXTENSION\] Makes each range's tables, of `ranges`, if not made,
    /// BOUNDS among them.
    ///
    /// # Errors
    ///
    /// As a range's node fails the definitions.
    pub fn prepare_ranges(&self, ranges: &[u64]) -> Result<()> {
        ranges.iter().try_for_each(|&range| self.on(range, |c| steps::define(c, &self.schema)))
    }

    /// \[EXTENSION\] Begins a transaction.
    pub fn begin(self: &Arc<Self>) -> Txn {
        let n = self.begun.fetch_add(1, Ordering::Relaxed);
        let at = self.tick();
        Txn {
            ranges: Arc::clone(self),
            name: format!("{}-{n}-{at}", self.me),
            at,
            read: BTreeMap::new(),
            writes: BTreeMap::new(),
            anchor: None,
            prepared: false,
        }
    }

    /// Runs `step` on range `range`'s writer, its connection made if none
    /// is held, and dropped if the step fails as a connection does.
    fn on<T>(&self, range: u64, step: impl FnOnce(&mut Connected) -> Result<T>) -> Result<T> {
        let link = {
            let mut links = self.links.lock().unwrap_or_else(PoisonError::into_inner);
            Arc::clone(links.entry(range).or_default())
        };
        let mut held = link.lock().unwrap_or_else(PoisonError::into_inner);
        if held.is_none() {
            *held = Some((self.connect)(range).map_err(RangeError::Failed)?);
        }
        let Some(connection) = held.as_mut() else { return Err(steps::lost("no connection")) };
        let outcome = step(connection);
        if matches!(&outcome, Err(RangeError::Unknown(_)) | Err(RangeError::Failed(_))) {
            *held = None;
        }
        outcome
    }

    /// The status of transaction `tx` on its anchor `anchor`, aborted
    /// first if PENDING past its deadline.
    fn decided(&self, anchor: u64, tx: &str) -> Result<Status> {
        Ok(self.on_record(anchor, |c| steps::expire(c, &self.schema, tx, micros()))?.1)
    }

    /// Resolves the intent of `tx` on `key`, by its anchor's record.
    /// Whether it is resolved.
    fn resolve(&self, key: &str, (tx, anchor): (&str, u64)) -> Result<bool> {
        let committed = match self.decided(anchor, tx)? {
            Status::Pending => return Ok(false),
            Status::Committed => true,
            Status::Aborted => false,
        };
        self.on_key(key, |c| steps::settle(c, &self.schema, key, (tx, committed)))?;
        Ok(true)
    }
}

/// Whether a step that met an intent tries again, by `patience`: at once
/// if it was `resolved` and time is left, as the next try finds the key
/// free, or after a wait if it is pending still.
fn waited(patience: &mut Patience, resolved: bool) -> bool {
    if resolved { patience.within() } else { patience.wait() }
}

impl Txn {
    /// \[EXTENSION\] Its timestamp.
    pub fn timestamp(&self) -> u64 {
        self.at
    }

    /// \[EXTENSION\] The value of `key`, none if it holds none: its own
    /// write if it wrote one, else what the key held at its timestamp.
    ///
    /// # Errors
    ///
    /// `RangeError::Conflict` if a later transaction wrote the key, or one
    /// before stays PENDING; as the range's node fails.
    pub fn get(&mut self, key: &str) -> Result<Option<String>> {
        if let Some(value) = self.writes.get(key) {
            return Ok(Some(value.clone()));
        }
        let value = self.read_at(key, self.at)?;
        self.read.insert(key.to_owned(), value.clone());
        Ok(value)
    }

    /// Reads `key` at `at`, resolving the intents in its way.
    fn read_at(&self, key: &str, at: u64) -> Result<Option<String>> {
        let ranges = &self.ranges;
        let mut patience = Patience::new(ranges.wait);
        loop {
            match ranges.on_key(key, |c| steps::read(c, &ranges.schema, key, (&self.name, at)))?.1 {
                steps::Read::Value(value, written) => {
                    ranges.saw(written);
                    return Ok(value);
                }
                steps::Read::Later(written) => {
                    ranges.saw(written);
                    return Err(RangeError::Conflict(format!("{key} was written at {written}, after {at}")));
                }
                steps::Read::Intent(tx, anchor) => {
                    let resolved = ranges.resolve(key, (&tx, anchor))?;
                    if !waited(&mut patience, resolved) {
                        return Err(RangeError::Conflict(format!("{key} holds a transaction's intent still pending")));
                    }
                }
            }
        }
    }

    /// \[EXTENSION\] Writes `value` to `key`, held until the commit.
    pub fn put(&mut self, key: &str, value: &str) {
        if self.anchor.is_none() {
            self.anchor = Some(self.ranges.route_of(key));
        }
        self.writes.insert(key.to_owned(), value.to_owned());
    }

    /// \[EXTENSION\] Prepares it, the first phase of its commit: its
    /// anchor records it PENDING and each range written holds its intents.
    /// A transaction prepared and then dropped stays PENDING until a reader
    /// aborts it past its deadline, as a coordinator's death leaves it.
    ///
    /// # Errors
    ///
    /// As `commit`'s, rolled back.
    pub fn prepare(&mut self) -> Result<()> {
        let Some(anchor) = self.anchor else { return Ok(()) };
        if self.prepared {
            return Ok(());
        }
        let ranges = Arc::clone(&self.ranges);
        let deadline = micros().saturating_add(u64::try_from(ranges.deadline.as_micros()).unwrap_or(u64::MAX));
        // The range that records it is its anchor, the range a merge
        // forwarded the first written to among them (RULES.md D3615).
        let (anchor, ()) = ranges.on_record(anchor, |c| steps::record(c, &ranges.schema, &self.name, (self.at, deadline)))?;
        self.anchor = Some(anchor);
        if let Err(e) = self.prepare_all() {
            self.abandon(anchor);
            return Err(e);
        }
        self.prepared = true;
        Ok(())
    }

    /// \[EXTENSION\] Commits it, as the module's documentation tells,
    /// prepared first if it is not.
    ///
    /// # Errors
    ///
    /// `RangeError::Conflict` if it is refused, rolled back; `Unknown` if
    /// the anchor's decision was asked and no answer came; as a range's
    /// node fails, rolled back.
    pub fn commit(mut self) -> Result<()> {
        let Some(first) = self.anchor else { return Ok(()) };
        self.prepare()?;
        // The range that recorded it, as a merge may have forwarded the
        // first one written.
        let anchor = self.anchor.unwrap_or(first);
        let ranges = Arc::clone(&self.ranges);
        let decided = ranges.on_record(anchor, |c| steps::decide(c, &ranges.schema, &self.name, self.at));
        let status = match decided {
            Ok((_, status)) => status,
            Err(RangeError::Unknown(_) | RangeError::Failed(_)) => self.ask_again(anchor)?,
            Err(RangeError::Conflict(why)) => return Err(RangeError::Conflict(why)),
        };
        if status != Status::Committed {
            self.abandon(anchor);
            return Err(RangeError::Conflict(format!("transaction {} was aborted past its deadline", self.name)));
        }
        self.settle_all(true);
        Ok(())
    }

    /// The anchor's decision, asked again after its answer was lost.
    fn ask_again(&self, anchor: u64) -> Result<Status> {
        let mut patience = Patience::new(self.ranges.wait);
        loop {
            match self.ranges.on_record(anchor, |c| steps::status(c, &self.ranges.schema, &self.name)) {
                Ok((_, Status::Pending)) => return Err(RangeError::Unknown(format!("transaction {} is pending still", self.name))),
                Ok((_, status)) => return Ok(status),
                Err(_) => {
                    if !patience.wait() {
                        return Err(RangeError::Unknown(format!("the anchor of transaction {} did not answer", self.name)));
                    }
                }
            }
        }
    }

    /// Prepares every range written at its timestamp, pushing it as the
    /// module's documentation tells, and sending its writes on to the
    /// ranges that hold them as their keys move (RULES.md D3613).
    /// It is pushed, and its writes sent on, again while the wait limit
    /// lasts, each pass a try made at once, as each follows another's
    /// progress (RULES.md D3924).
    fn prepare_all(&mut self) -> Result<()> {
        let patience = Patience::new(self.ranges.wait);
        loop {
            let pass = self.prepare_once()?;
            if !matches!(pass, Pass::Prepared) && !patience.within() {
                let wait = patience.limit();
                return Err(RangeError::Conflict(format!("transaction {} was pushed or its keys moved for {wait:?}", self.name)));
            }
            match pass {
                Pass::Prepared => return Ok(()),
                Pass::Past(past) => self.push(past)?,
                Pass::Sent => {}
            }
        }
    }

    /// Prepares each range written once, as far as the range each key is
    /// sent to holds it.
    fn prepare_once(&self) -> Result<Pass> {
        let ranges = &self.ranges;
        let mut by_range: BTreeMap<u64, Vec<(&str, &str)>> = BTreeMap::new();
        for (key, value) in &self.writes {
            by_range.entry(ranges.route_of(key)).or_default().push((key.as_str(), value.as_str()));
        }
        let anchor = self.anchor.unwrap_or_default();
        let mut past = None;
        for (range, writes) in by_range {
            let Some(prepared) = self.prepare_range(range, &writes, anchor)? else {
                // A key of them is another range's now, or moving: each is
                // found, and they are prepared again where they are.
                for (key, _) in &writes {
                    ranges.on_key(key, |c| steps::locate(c, &ranges.schema, key))?;
                }
                return Ok(Pass::Sent);
            };
            match prepared {
                steps::Prepared::Done => {}
                steps::Prepared::Later(written) => {
                    ranges.saw(written);
                    return Err(RangeError::Conflict(format!("range {range} holds a write after {}", self.at)));
                }
                steps::Prepared::ReadAt(read) => past = past.max(Some(read)),
                steps::Prepared::Intent(key, ..) => {
                    return Err(RangeError::Conflict(format!("{key} of range {range} holds an intent still pending")));
                }
            }
        }
        Ok(past.map_or(Pass::Prepared, Pass::Past))
    }

    /// Prepares `writes` on `range`, resolving the intents in their way;
    /// none if the range holds one of them no more, or keys move to or
    /// from it.
    fn prepare_range(&self, range: u64, writes: &[(&str, &str)], anchor: u64) -> Result<Option<steps::Prepared>> {
        let ranges = &self.ranges;
        let mut patience = Patience::new(ranges.wait);
        loop {
            let prepared = match ranges.on(range, |c| steps::prepare(c, &ranges.schema, writes, (&self.name, self.at, anchor)))? {
                Placed::Here(prepared, held) => {
                    ranges.learn(range, held);
                    prepared
                }
                Placed::Away(Away::Moved(_, held)) => {
                    ranges.learn(range, held);
                    return Ok(None);
                }
                Placed::Away(Away::Moving) => return Ok(None),
            };
            let steps::Prepared::Intent(key, tx, theirs) = prepared else { return Ok(Some(prepared)) };
            let resolved = ranges.resolve(&key, (&tx, theirs))?;
            if !waited(&mut patience, resolved) {
                return Err(RangeError::Conflict(format!("range {range} holds another transaction's intent still pending")));
            }
        }
    }

    /// Pushes its timestamp past `past`, every key read read again there.
    fn push(&mut self, past: u64) -> Result<()> {
        self.ranges.saw(past);
        let at = self.ranges.tick();
        for (key, value) in &self.read {
            if self.read_at(key, at)? != *value {
                return Err(RangeError::Conflict(format!("{key} changed as transaction {} was pushed", self.name)));
            }
        }
        self.at = at;
        Ok(())
    }

    /// Aborts it at its anchor, its intents then cleared, as far as they
    /// can be now; a reader clears the rest by the anchor's record.
    fn abandon(&self, anchor: u64) {
        let ranges = &self.ranges;
        let aborted = ranges.on_record(anchor, |c| steps::abort(c, &ranges.schema, &self.name)).is_ok();
        if aborted {
            self.settle_all(false);
        }
    }

    /// Resolves its intents, applied if `committed`, as far as they can be
    /// now.
    fn settle_all(&self, committed: bool) {
        let ranges = &self.ranges;
        for key in self.writes.keys() {
            // An intent not resolved now is resolved by its next reader.
            let _later = ranges.on_key(key, |c| steps::settle(c, &ranges.schema, key, (&self.name, committed)));
        }
    }
}
