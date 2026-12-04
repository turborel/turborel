//! \[DESIGN\] The database as an execution sees it, its state and the
//! values of its statement's slots (`Expr::Dynamic`) if the plan it runs
//! is a kept one that reads them where they are (RULES.md D610).
//!
//! Every operator is opened with it, and hands it to those it opens and to
//! the runner of its subqueries, so a plan opened, or a subquery run,
//! after its statement ended, as a cursor's rows are pulled, reads the
//! values its own execution began with.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::ops::Deref;
use std::sync::{Arc, Mutex};

use crate::db::State;
use crate::error::Result;
use crate::exec::KeptSubqueries;
use crate::fulltext::rank::Statistics;
use crate::fulltext::shipped::{Frozen, Shipped};
use crate::index::{Probe, Ranked};
use crate::physical::{ProbeSlot, Spread, placed};
use crate::sync::lock_builtin;
use crate::value::Value;

/// The values of a statement's slots, by place, shared by what its
/// execution opens.
pub type Slots = Arc<[Value]>;

/// \[DESIGN\] (RULES.md D1578) The ranking statistics a part's statement
/// read, by index, as the part carries them to a member.
pub type Shipments = Arc<BTreeMap<String, Arc<Shipped>>>;

/// \[DESIGN\] (RULES.md D87, D3080) The ranking statistics a statement
/// took of each index, by name, shared by every part of it.
type Ranked = Arc<Mutex<BTreeMap<String, Option<Arc<dyn Statistics>>>>>;

/// The state a plan is executed in, and its statement's slot values.
#[derive(Clone)]
pub struct Db {
    state: Arc<State>,
    slots: Option<Slots>,
    /// Of a kept plan, what its correlated subqueries settled (RULES.md D793).
    subqueries: Option<Arc<KeptSubqueries>>,
    /// \[EXTENSION\] Of a part run in parallel, how far its pipeline
    /// spreads over the members of its replica group (RULES.md D1518).
    spread: Spread,
    /// \[DESIGN\] Of a part a member runs, the ranking statistics its
    /// statement read of each index, by name (RULES.md D1578).
    shipped: Option<Shipments>,
    /// \[DESIGN\] The ranking statistics its statement took (RULES.md D3080).
    ranked: Ranked,
}

impl Db {
    /// `state`, for a plan with no slots.
    pub fn of(state: &Arc<State>) -> Db {
        Db { state: Arc::clone(state), slots: None, subqueries: None, spread: Spread::NONE, shipped: None, ranked: Ranked::default() }
    }

    /// `state`, for a kept plan whose slots hold `slots` (RULES.md D610).
    pub fn slotted(state: &Arc<State>, slots: Slots) -> Db {
        Db {
            state: Arc::clone(state),
            slots: Some(slots),
            subqueries: None,
            spread: Spread::NONE,
            shipped: None,
            ranked: Ranked::default(),
        }
    }

    /// Its statement's slots, executed in `state`, a copy of its own made
    /// for a part of the statement.
    #[must_use]
    pub fn in_state(&self, state: Arc<State>) -> Db {
        Db { state, ..self.clone() }
    }

    /// It, running a kept plan whose correlated subqueries keep what they
    /// settled in `subqueries` (RULES.md D793).
    #[must_use]
    pub fn keeping(self, subqueries: Arc<KeptSubqueries>) -> Db {
        Db { subqueries: Some(subqueries), ..self }
    }

    /// \[EXTENSION\] It, running a part run in parallel whose pipeline
    /// spreads over the members of its replica group as `spread` says
    /// (RULES.md D1518). A part within it is run by its own.
    #[must_use]
    pub(crate) fn spread_as(&self, spread: Spread) -> Db {
        Db { spread, ..self.clone() }
    }

    /// \[DESIGN\] (RULES.md D1578) It, running a part on a member whose
    /// statement read `shipped`, so Rank's calls and reads by each of
    /// those indexes weigh by them, not by the member's own.
    #[must_use]
    pub(crate) fn shipping(self, shipped: Shipments) -> Db {
        Db { shipped: (!shipped.is_empty()).then_some(shipped), ..self }
    }

    /// \[DESIGN\] (RULES.md D1578) The ranking statistics of index `index`
    /// a rank reads, the member's own `own` as they are, or, if it runs a
    /// part whose statement's were carried here, those (`Frozen`).
    pub(crate) fn as_shipped(&self, index: &str, own: Option<Arc<dyn Statistics>>) -> Option<Arc<dyn Statistics>> {
        match (own, self.shipped.as_ref().and_then(|shipped| shipped.get(index))) {
            (Some(own), Some(shipped)) => Some(Frozen::of(own, Arc::clone(shipped))),
            (own, _) => own,
        }
    }

    /// \[DESIGN\] (RULES.md D87, D1578, D3080) The ranking statistics of
    /// index `index` its statement weighs by, taken the first time a part
    /// of it asks and kept, so every part here, on any thread, and every
    /// part it sends a member weighs each document by the same, whatever
    /// the index takes in or gives up meanwhile. An index dropped since the
    /// statement was bound ranks nothing. \[EXTENSION\] Of a partitioned
    /// table's index, or one it made, they are its partitions' indexes'
    /// together (RULES.md D158).
    ///
    /// # Errors
    ///
    /// As taking them.
    pub(crate) fn ranking_statistics(&self, index: &str) -> Result<Option<Arc<dyn Statistics>>> {
        if let Some(taken) = lock_builtin(&self.ranked).get(index) {
            return Ok(taken.clone());
        }
        let template = crate::catalog::template_of(index).unwrap_or(index);
        let read = if self.template(template).is_some() {
            self.template_statistics(template)?
        } else {
            match self.index_of(index) {
                Ok(ix) => Arc::clone(ix).ranked().map(Ranked::ranking_statistics).transpose()?.flatten(),
                Err(_) => None,
            }
        };
        let read = self.as_shipped(index, read);
        // Of parts asking at once, the statistics kept first are each one's.
        Ok(lock_builtin(&self.ranked).entry(index.to_owned()).or_insert(read).clone())
    }

    /// \[EXTENSION\] How far the pipeline of the part it runs spreads.
    pub(crate) fn spread(&self) -> Spread {
        self.spread
    }

    /// What its kept plan's correlated subqueries settled, if it runs one.
    pub(crate) fn subqueries(&self) -> Option<&KeptSubqueries> {
        self.subqueries.as_deref()
    }

    /// The state it is executed in.
    pub fn state(&self) -> &Arc<State> {
        &self.state
    }

    /// `probe`, each of `slots` placed with its slot's value, or as it is
    /// if it has none (RULES.md D610).
    ///
    /// # Errors
    ///
    /// As `physical::placed`, or SQLCODE -910 if it has no slot values.
    pub fn probe<'p>(&self, probe: &'p Probe, slots: &[ProbeSlot]) -> Result<Cow<'p, Probe>> {
        placed(probe, slots, self.slots.as_deref().unwrap_or_default())
    }

    /// The values of its statement's slots, if it has any.
    pub fn slots(&self) -> Option<&Slots> {
        self.slots.as_ref()
    }
}

impl Deref for Db {
    type Target = Arc<State>;

    fn deref(&self) -> &Arc<State> {
        &self.state
    }
}

impl From<Arc<State>> for Db {
    fn from(state: Arc<State>) -> Db {
        Db { state, slots: None, subqueries: None, spread: Spread::NONE, shipped: None, ranked: Ranked::default() }
    }
}

/// What a plan is opened in, an execution's `Db` as it is or a state
/// alone, for a plan with no slots.
pub trait Opening {
    /// The `Db` a plan is opened in.
    fn opening(&self) -> Cow<'_, Db>;
}

impl Opening for Db {
    fn opening(&self) -> Cow<'_, Db> {
        Cow::Borrowed(self)
    }
}

impl Opening for Arc<State> {
    fn opening(&self) -> Cow<'_, Db> {
        Cow::Owned(Db::of(self))
    }
}
