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
use std::sync::Arc;

use crate::db::State;
use crate::error::Result;
use crate::exec::KeptSubqueries;
use crate::fulltext::rank::Statistics;
use crate::fulltext::shipped::{Frozen, Shipped};
use crate::index::Probe;
use crate::physical::{ProbeSlot, placed};
use crate::value::Value;

/// The values of a statement's slots, by place, shared by what its
/// execution opens.
pub type Slots = Arc<[Value]>;

/// \[DESIGN\] (RULES.md D1578) The ranking statistics a part's statement
/// read, by index, as the part carries them to a member.
pub type Shipments = Arc<BTreeMap<String, Arc<Shipped>>>;

/// The state a plan is executed in, and its statement's slot values.
#[derive(Clone)]
pub struct Db {
    state: Arc<State>,
    slots: Option<Slots>,
    /// Of a kept plan, what its correlated subqueries settled (RULES.md D793).
    subqueries: Option<Arc<KeptSubqueries>>,
    /// \[EXTENSION\] Of a part run in parallel, the most members of its
    /// replica group its pipeline spreads to, 0 for none (RULES.md D1518).
    spread: usize,
    /// \[DESIGN\] Of a part a member runs, the ranking statistics its
    /// statement read of each index, by name (RULES.md D1578).
    shipped: Option<Shipments>,
}

impl Db {
    /// `state`, for a plan with no slots.
    pub fn of(state: &Arc<State>) -> Db {
        Db { state: Arc::clone(state), slots: None, subqueries: None, spread: 0, shipped: None }
    }

    /// `state`, for a kept plan whose slots hold `slots` (RULES.md D610).
    pub fn slotted(state: &Arc<State>, slots: Slots) -> Db {
        Db { state: Arc::clone(state), slots: Some(slots), subqueries: None, spread: 0, shipped: None }
    }

    /// Its statement's slots, executed in `state`, a copy of its own made
    /// for a part of the statement.
    #[must_use]
    pub fn in_state(&self, state: Arc<State>) -> Db {
        Db { state, slots: self.slots.clone(), subqueries: self.subqueries.clone(), spread: self.spread, shipped: self.shipped.clone() }
    }

    /// It, running a kept plan whose correlated subqueries keep what they
    /// settled in `subqueries` (RULES.md D793).
    #[must_use]
    pub fn keeping(self, subqueries: Arc<KeptSubqueries>) -> Db {
        Db { subqueries: Some(subqueries), ..self }
    }

    /// \[EXTENSION\] It, running a part run in parallel whose pipeline
    /// spreads to at most `members` members of its replica group, 0 for
    /// none (RULES.md D1518). A part within it is run by its own.
    #[must_use]
    pub(crate) fn spread_as(&self, members: usize) -> Db {
        Db { spread: members, ..self.clone() }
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

    /// \[EXTENSION\] The most members the pipeline of the part it runs
    /// spreads to, 0 for none.
    pub(crate) fn spread(&self) -> usize {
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
        Db { state, slots: None, subqueries: None, spread: 0, shipped: None }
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
