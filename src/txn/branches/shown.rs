//! \[EXTENSION\] (RULES.md D4252) What a range shows of the transactions
//! over ranges it takes part in: each branch prepared here, each branch
//! served here and not yet prepared, each decision its anchor keeps, and
//! the last few transactions whose part here ended, with how. The last
//! are kept in memory alone, `RECENT` of them, newest last, so a range
//! shows what it recently decided and answers a fellow that asks
//! (`fellows.rs`). None of it is a second record: the prepare, commit and
//! end records are (RULES.md D3777).

use std::time::Instant;

use super::{Branch, Branches};
use crate::span::wire::Decision;
use crate::sync::lock;

/// \[DESIGN\] How many ended transactions a range remembers. A fellow
/// asks only while an anchor's failover lasts, a few seconds, so a few
/// hundred ended ones cover the commits of that time on a busy range, and
/// one forgotten is answered not yet decided, which is safe.
pub(crate) const RECENT: usize = 256;

/// \[EXTENSION\] A transaction whose part here ended.
#[derive(Debug, Clone)]
pub(crate) struct Ended {
    name: Vec<u8>,
    /// Whether this range is its anchor.
    anchor: bool,
    /// Its ranges but the anchor, as known here.
    ranges: Vec<u64>,
    /// Its branch's prepare time here, if it prepared.
    time: Option<u64>,
    /// Its global timestamp, if it committed.
    global: Option<u64>,
    since: Instant,
}

/// \[EXTENSION\] How a transaction over ranges stands on a range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxnState {
    /// Its branch is served here and not yet prepared.
    Active,
    /// A fellow's question refused its branch here.
    Refused,
    /// Its branch here is prepared and undecided.
    Prepared,
    /// Its branch here was told to commit, and waits for those before it.
    Committing,
    /// It committed, and this range, its anchor, keeps the decision for
    /// branches that have not learned it.
    Kept,
    /// Its part here ended committed.
    Committed,
    /// Its part here ended rolled back.
    RolledBack,
}

impl TxnState {
    /// Its word, as the views show it.
    pub fn word(self) -> &'static str {
        match self {
            TxnState::Active => "ACTIVE",
            TxnState::Refused => "REFUSED",
            TxnState::Prepared => "PREPARED",
            TxnState::Committing => "COMMITTING",
            TxnState::Kept | TxnState::Committed => "COMMITTED",
            TxnState::RolledBack => "ROLLED BACK",
        }
    }
}

/// \[EXTENSION\] A transaction over ranges as a range shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TxnShown {
    /// Its name.
    pub name: Vec<u8>,
    /// Whether this range is its anchor, whose node coordinates it.
    pub anchor: bool,
    /// How it stands here.
    pub state: TxnState,
    /// Its ranges but the anchor, as known here.
    pub ranges: Vec<u64>,
    /// The ranges yet to learn its decision, of a decision kept.
    pub awaiting: Vec<u64>,
    /// Its branch's prepare time here, a hybrid reading.
    pub prepared: Option<u64>,
    /// Its global timestamp, once decided committed.
    pub global: Option<u64>,
    /// The milliseconds since it came to stand so, if known.
    pub age_ms: Option<u64>,
}

/// The milliseconds since `since`.
fn age(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
}

impl Branches {
    /// Remembers that the part of the transaction `name` here, `branch`,
    /// ended, committed at `global` or rolled back with none.
    pub(super) fn ended_last(&self, name: &[u8], branch: &Branch, global: Option<u64>) {
        let anchor = !branch.ranges.is_empty();
        let ranges = if anchor { branch.ranges.clone() } else { branch.fellows.clone() };
        self.remember(Ended { name: name.to_vec(), anchor, ranges, time: Some(branch.time), global, since: Instant::now() });
    }

    /// Remembers that the branch `name`, of a transaction of `fellows`,
    /// rolled back before it prepared.
    pub(super) fn rolled_back_unprepared(&self, name: &[u8], fellows: Vec<u64>) {
        self.remember(Ended { name: name.to_vec(), anchor: false, ranges: fellows, time: None, global: None, since: Instant::now() });
    }

    /// Remembers `ended`, forgetting the oldest past `RECENT`.
    fn remember(&self, ended: Ended) {
        if let Ok(mut recent) = lock(&self.recent) {
            recent.retain(|e| e.name != ended.name);
            if recent.len() >= RECENT {
                recent.pop_front();
            }
            recent.push_back(ended);
        }
    }

    /// The decision the part of the transaction `name` here learned as it
    /// ended, if it is remembered.
    pub(super) fn learned_last(&self, name: &[u8]) -> Option<Decision> {
        let recent = lock(&self.recent).ok()?;
        let ended = recent.iter().rev().find(|e| e.name == name)?;
        Some(ended.global.map_or(Decision::Aborted, Decision::Committed))
    }

    /// \[EXTENSION\] Every transaction over ranges this range shows, in
    /// the order of their names, as the module's documentation says.
    pub fn shown(&self) -> Vec<TxnShown> {
        let recent: Vec<Ended> = lock(&self.recent).map(|r| r.iter().cloned().collect()).unwrap_or_default();
        let last = |name: &[u8]| recent.iter().rev().find(|e| e.name == name);
        let mut shown: Vec<TxnShown> = Vec::new();
        let mut add = |name: &[u8], (anchor, state, ranges): (bool, TxnState, Vec<u64>), awaiting, (prepared, global, age_ms)| {
            shown.push(TxnShown { name: name.to_vec(), anchor, state, ranges, awaiting, prepared, global, age_ms });
        };
        for (name, refused, ranges) in self.serving_now() {
            let state = if refused { TxnState::Refused } else { TxnState::Active };
            add(&name, (false, state, ranges), Vec::new(), (None, None, None));
        }
        if let Ok(held) = lock(&self.held) {
            for (name, b) in held.iter() {
                let anchor = !b.ranges.is_empty();
                let state = if b.global.is_some() { TxnState::Committing } else { TxnState::Prepared };
                let ranges = if anchor { b.ranges.clone() } else { b.fellows.clone() };
                add(name, (anchor, state, ranges), Vec::new(), (Some(b.time), b.global, Some(age(b.since))));
            }
        }
        if let Ok(decided) = lock(&self.decided) {
            for (name, d) in decided.iter() {
                let awaiting: Vec<u64> = d.awaiting.iter().copied().collect();
                // The anchor's branch ended as the decision was kept, so it
                // is remembered, unless the decision was kept again by
                // replay, which knows the ranges yet to learn it alone.
                let (ranges, prepared) = last(name).map_or_else(|| (awaiting.clone(), None), |e| (e.ranges.clone(), e.time));
                add(name, (true, TxnState::Kept, ranges), awaiting, (prepared, Some(d.global), Some(age(d.since))));
            }
        }
        for e in &recent {
            if !shown.iter().any(|s| s.name == e.name) {
                let state = if e.global.is_some() { TxnState::Committed } else { TxnState::RolledBack };
                shown.push(TxnShown {
                    name: e.name.clone(),
                    anchor: e.anchor,
                    state,
                    ranges: e.ranges.clone(),
                    awaiting: Vec::new(),
                    prepared: e.time,
                    global: e.global,
                    age_ms: Some(age(e.since)),
                });
            }
        }
        shown.sort_by(|a, b| a.name.cmp(&b.name));
        shown
    }
}
