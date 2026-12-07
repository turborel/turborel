//! \[EXTENSION\] (RULES.md D3788) The seam between a spanning database and
//! the server that links its ranges. The core knows no network (RULES.md
//! D57). A server registers a `Ranger` on a compute node's database, which
//! names the node's own range, keeps its hybrid clock, and opens a `BranchLink` to the writer of another
//! range. The core writes and reads the link's messages (`span/wire.rs`),
//! and the server moves them undecoded. A writer serves a branch through
//! `Database::serve_branch`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock, Weak};
use std::time::Duration;

use super::RangeMap;
use super::bounds::Bounds;
use super::keys::Interval;
use crate::catalog::QualifiedName;
use crate::error::Result;

/// \[EXTENSION\] The link to one range's writer, carrying one branch's
/// messages each way, whole and in order. The link is closed as it is
/// dropped, which rolls back the branch on the writer unless it is
/// prepared.
pub trait BranchLink: Send + Sync {
    /// Sends `message` to the other side.
    ///
    /// # Errors
    ///
    /// SQLCODE -919 if the link is lost.
    fn send(&self, message: Vec<u8>) -> Result<()>;

    /// The next message from the other side, waiting up to `wait` for one.
    /// None if none came within it.
    ///
    /// # Errors
    ///
    /// SQLCODE -919 if the link is lost or the other side closed it.
    fn recv(&self, wait: Duration) -> Result<Option<Vec<u8>>>;
}

/// \[EXTENSION\] What a compute node of a spanning database knows of its
/// ranges, and how it reaches their writers.
pub trait Ranger: Send + Sync {
    /// The range the node writes.
    fn own(&self) -> u64;

    /// Opens a link to the writer of `range` for one branch.
    ///
    /// # Errors
    ///
    /// SQLCODE -919 if no writer of it can be reached.
    fn open(&self, range: u64) -> Result<Box<dyn BranchLink>>;

    /// The node's hybrid clock reading, later than any before (RULES.md
    /// D3779).
    fn now(&self) -> u64;

    /// Moves the node's hybrid clock past `at`, a reading another node
    /// sent.
    fn saw(&self, at: u64);

    /// How long a branch prepared with no link waits before it asks its
    /// anchor range its decision again: the least wait, and the most its
    /// doubling ceiling reaches (RULES.md D3777). A server gives its tick,
    /// the least time a range's log commits in, and CLUSTER.LOG_WAIT_MS,
    /// past which a commit on the anchor is itself in doubt.
    fn outcome_waits(&self) -> (Duration, Duration);

    /// Told that a transaction this node coordinates reached `point` of
    /// its commit (RULES.md D4230). A server does nothing.
    fn reached(&self, _point: super::Point) {}
}

/// \[DESIGN\] The ranger registered, if one is, shared by every state of a
/// database (`Jobs::ranging`).
#[derive(Default)]
pub(crate) struct Ranging {
    ranger: RwLock<Option<Arc<dyn Ranger>>>,
    /// The last span tag drawn here, its anchor's counter in its low bits.
    drawn: AtomicU64,
    /// The tags a branch was given for the tables its definitions make,
    /// by name, taken in place of drawing (`Session::set_span_tags`).
    given: Mutex<HashMap<QualifiedName, u64>>,
    /// The keys the node's own range holds, none until it is told them,
    /// so it holds every key it is sent (RULES.md D3612).
    bounds: RwLock<Option<Arc<Bounds>>>,
    /// What the node learned of the other ranges' bounds (RULES.md D3772).
    map: RwLock<Arc<RangeMap>>,
    /// Whether it was told bounds, read with no lock on every row read by
    /// its id, so a database that spans no ranges pays a load alone.
    spans: AtomicBool,
    /// The ranges next to each range, below and above, as it said.
    next: Mutex<HashMap<u64, (u64, u64)>>,
    /// The transactions keeping branches, by id, so a scan run by a
    /// transaction's id reaches its branches.
    keeping: Mutex<Keeping>,
    /// \[EXTENSION\] The range's bounds lock (RULES.md D3789).
    gate: Arc<super::gate::Gate>,
    /// \[EXTENSION\] How many times its bounds changed, which a kept plan
    /// is of (RULES.md D3789).
    epoch: AtomicU64,
    /// \[EXTENSION\] Held by the hand-off this range runs, so one runs at
    /// a time and none is ended as cut short while it runs (RULES.md D3789).
    handing: Mutex<()>,
}

/// \[EXTENSION\] The transactions keeping branches, and the count at
/// which those dropped unended are next looked for.
#[derive(Default)]
struct Keeping {
    /// Each transaction, by id.
    by_id: HashMap<crate::txn::TxId, Weak<crate::txn::Txn>>,
    /// The count at which the next look is made.
    prune_at: usize,
}

/// \[EXTENSION\] The bits of a span tag below its anchor range (RULES.md
/// D3771).
const COUNTER_BITS: u32 = 40;

/// \[DESIGN\] The least count of transactions kept at which those
/// dropped unended are looked for. Fewer cost little to keep, and a look
/// at each doubling past it costs one step a begin, amortized.
const KEEPING_PRUNED: usize = 64;

impl Ranging {
    /// Registers `ranger`, in place of any before it.
    pub(crate) fn set(&self, ranger: Option<Arc<dyn Ranger>>) {
        *self.ranger.write().unwrap_or_else(PoisonError::into_inner) = ranger;
    }

    /// The ranger, if one is registered.
    pub(crate) fn get(&self) -> Option<Arc<dyn Ranger>> {
        self.ranger.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// \[EXTENSION\] The span tag of the base table `name` made now, as
    /// RULES.md D3771 draws it: the tag given for it, else the anchor range
    /// above the next of the anchor's counter, past every tag of `held`,
    /// the catalog's. None if no ranger is registered, so the database
    /// spans no ranges, or if its range is past those a tag can name. A
    /// tag given stays given, as a definition is made again each time it
    /// waits for one more lock (`db/definitions.rs`), until another is
    /// given for the table.
    pub(crate) fn draw(&self, name: &QualifiedName, held: impl Iterator<Item = u64>) -> Option<u64> {
        if let Some(&given) = self.given.lock().unwrap_or_else(PoisonError::into_inner).get(name) {
            return Some(given);
        }
        let own = self.get()?.own();
        let anchor = (own < 1_u64 << (u64::BITS - COUNTER_BITS)).then_some(own << COUNTER_BITS)?;
        let floor = held.filter(|t| t >> COUNTER_BITS == own).fold(anchor, u64::max);
        let mut last = self.drawn.load(Ordering::Acquire);
        loop {
            let next = last.max(floor).saturating_add(1);
            match self.drawn.compare_exchange_weak(last, next, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => return Some(next),
                Err(now) => last = now,
            }
        }
    }

    /// \[EXTENSION\] The keys the node's own range holds, if it was told.
    pub(crate) fn bounds(&self) -> Option<Arc<Bounds>> {
        self.bounds.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// \[EXTENSION\] Makes `bounds` the keys the node's own range holds,
    /// and notes them in its map.
    pub(crate) fn set_bounds(&self, bounds: Bounds) {
        self.learn(bounds.range, bounds.keys.clone());
        // [EXTENSION] RULES.md D3789. The keys it handed are its peer's
        // now, or soon, and a range that gave every key forwards to it.
        if let Some(handed) = bounds.handing.as_ref().filter(|_| bounds.peer != 0) {
            self.learn(bounds.peer, handed.clone());
        }
        if bounds.state == super::bounds::State::Forwarded && bounds.peer != 0 {
            let mut map = self.map.write().unwrap_or_else(PoisonError::into_inner);
            Arc::make_mut(&mut map).forward(bounds.range, bounds.peer);
        }
        *self.bounds.write().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(bounds));
        self.epoch.fetch_add(1, Ordering::AcqRel);
        self.spans.store(true, Ordering::Release);
    }

    /// \[EXTENSION\] The range's bounds lock (RULES.md D3789).
    pub(crate) fn gate(&self) -> &Arc<super::gate::Gate> {
        &self.gate
    }

    /// \[EXTENSION\] The lock a hand-off of this range holds while it
    /// runs (RULES.md D3789).
    pub(crate) fn handing(&self) -> &Mutex<()> {
        &self.handing
    }

    /// \[EXTENSION\] How many times its bounds changed since it opened.
    pub(crate) fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }

    /// \[EXTENSION\] Whether the node was told its range's bounds, so rows
    /// of other ranges may be named.
    pub(crate) fn spans(&self) -> bool {
        self.spans.load(Ordering::Acquire)
    }

    /// \[EXTENSION\] What the node learned of the ranges' bounds.
    pub(crate) fn map(&self) -> Arc<RangeMap> {
        Arc::clone(&self.map.read().unwrap_or_else(PoisonError::into_inner))
    }

    /// \[EXTENSION\] Notes that `range` holds `keys`, as it said.
    pub(crate) fn learn(&self, range: u64, keys: Interval) {
        let mut map = self.map.write().unwrap_or_else(PoisonError::into_inner);
        Arc::make_mut(&mut map).hold(range, keys);
    }

    /// \[EXTENSION\] Notes that `range` said it lies between `below` and
    /// `above`.
    pub(crate) fn learn_next(&self, range: u64, (below, above): (u64, u64)) {
        self.next.lock().unwrap_or_else(PoisonError::into_inner).insert(range, (below, above));
    }

    /// \[EXTENSION\] The range to ask about the keys from `low` up to
    /// `high`, which no range is known to hold: the one above the range
    /// known nearest below them, else the one below the range known nearest
    /// above them, else the one next to the node's own toward them. 0 if
    /// none is known. Each range asked that holds none of them answers with
    /// its bounds and its neighbours, so the next ask is a range nearer.
    pub(crate) fn toward(&self, keys: &Interval) -> u64 {
        let map = self.map();
        let next = self.next.lock().unwrap_or_else(PoisonError::into_inner);
        let own = self.bounds();
        let side = |range: u64| {
            let of = own.as_ref().filter(|b| b.range == range).map(|b| (b.below, b.above));
            of.or_else(|| next.get(&range).copied())
        };
        let up = map.below(&keys.low).and_then(side).map(|(_, above)| above);
        let down = || keys.high.as_deref().and_then(|high| map.above(high)).and_then(side).map(|(below, _)| below);
        up.filter(|r| *r != 0).or_else(down).filter(|r| *r != 0).unwrap_or_else(|| own.map_or(0, |b| b.toward(&keys.low)))
    }

    /// \[EXTENSION\] Notes that `tx` keeps branches. A transaction ended
    /// is forgotten as it ends (`ended`), so one dropped unended is all
    /// that is left. Those are looked for once the count reaches twice
    /// what the last look left, and `KEEPING_PRUNED` at least, so a begin
    /// costs a constant amortized however many sessions run, as a table
    /// that doubles as it fills does, not a look at every transaction.
    pub(crate) fn keeps(&self, tx: &Arc<crate::txn::Txn>) {
        let mut keeping = self.keeping.lock().unwrap_or_else(PoisonError::into_inner);
        if keeping.by_id.len() >= keeping.prune_at {
            keeping.by_id.retain(|_, t| t.strong_count() > 0);
            keeping.prune_at = keeping.by_id.len().saturating_mul(2).max(KEEPING_PRUNED);
        }
        keeping.by_id.insert(tx.id, Arc::downgrade(tx));
    }

    /// \[EXTENSION\] Forgets transaction `id`, ended.
    pub(crate) fn ended(&self, id: crate::txn::TxId) {
        self.keeping.lock().unwrap_or_else(PoisonError::into_inner).by_id.remove(&id);
    }

    /// \[EXTENSION\] The transaction `id`, if it keeps branches.
    pub(crate) fn keeper(&self, id: crate::txn::TxId) -> Option<Arc<crate::txn::Txn>> {
        self.keeping.lock().unwrap_or_else(PoisonError::into_inner).by_id.get(&id).and_then(Weak::upgrade)
    }

    /// \[EXTENSION\] Gives the tables `tags` names the tags their
    /// definitions take in place of drawing (RULES.md D3771).
    pub(crate) fn give(&self, tags: Vec<(QualifiedName, u64)>) {
        self.given.lock().unwrap_or_else(PoisonError::into_inner).extend(tags);
    }
}
