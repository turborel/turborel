//! What the simulator checks of a run, as it runs. It checks [VRR §8.1]'s
//! safety, "every committed operation survives into all subsequent views
//! in the same position in the serial order". At most one replica serves as
//! primary in each view of each epoch, the one the view names. Commits are
//! told only to a serving primary and never go back. Outcomes of records in
//! doubt are as the log decided them. No read is confirmed on a primary
//! once a later view has served (RULES.md D1417).

use std::collections::BTreeMap;

use turborel_replication::ReplicaId;

/// A violation, as the test reports it.
pub type Violation = String;

/// The record a replica appended at a position, and the outcome it was
/// told, kept or not, or unknown to it.
#[derive(Debug, Clone)]
struct Outcome {
    replica: ReplicaId,
    at: u64,
    record: Vec<u8>,
    kept: Option<bool>,
}

/// What a run has shown so far.
#[derive(Debug, Default)]
pub struct Checker {
    /// The committed log as far as any replica has shown it.
    committed: Vec<Vec<u8>>,
    /// Who served as primary in each view of each epoch.
    primaries: BTreeMap<(u64, u64), ReplicaId>,
    /// The outcomes told.
    outcomes: Vec<Outcome>,
    /// Records acknowledged to a serving primary's database as committed.
    pub acknowledged: u64,
}

impl Checker {
    /// The committed log as far as shown.
    pub fn committed(&self) -> &[Vec<u8>] {
        &self.committed
    }

    /// `log`, the records after `first`, is shown committed by `replica`. It
    /// must agree with what was shown before, position by position. A
    /// position no replica showed before, past those shown, is taken as
    /// shown now. One let go everywhere stays as it was shown.
    pub fn commit(&mut self, replica: ReplicaId, first: u64, log: &[Vec<u8>]) -> Result<(), Violation> {
        for (offset, record) in log.iter().enumerate() {
            let index = usize::try_from(first).unwrap() + offset;
            match self.committed.get(index) {
                Some(known) => {
                    if known != record {
                        return Err(format!(
                            "replica {} shows {record:?} committed at {}, where {known:?} was committed",
                            replica.0,
                            index + 1
                        ));
                    }
                }
                None => {
                    if index != self.committed.len() {
                        return Err(format!(
                            "replica {} shows a log after position {}, past the {} shown",
                            replica.0,
                            first,
                            self.committed.len()
                        ));
                    }
                    self.committed.push(record.clone());
                }
            }
        }
        Ok(())
    }

    /// `replica` serves as primary of `view` of `epoch`, whose members are
    /// `members`. It must be the one the view names, and none served it
    /// before.
    pub fn serves(&mut self, replica: ReplicaId, (epoch, view): (u64, u64), members: &[ReplicaId]) -> Result<(), Violation> {
        if members.is_empty() {
            return Err(format!("replica {} serves view {view} of epoch {epoch}, which no replica entered", replica.0));
        }
        let named = members[usize::try_from(view % u64::try_from(members.len()).unwrap()).unwrap()];
        if named != replica {
            return Err(format!("replica {} serves view {view} of epoch {epoch}, whose primary is {}", replica.0, named.0));
        }
        if let Some(other) = self.primaries.insert((epoch, view), replica) {
            return Err(format!("replicas {} and {} both served as primary of view {view} of epoch {epoch}", other.0, replica.0));
        }
        Ok(())
    }

    /// `replica`, serving as primary of `view` of `epoch`, confirms reads
    /// now. No later view of any epoch may have served, whose primary may
    /// have changed what they read (RULES.md D1417).
    pub fn reads(&self, replica: ReplicaId, (epoch, view): (u64, u64)) -> Result<(), Violation> {
        match self.primaries.range((epoch, view.saturating_add(1))..).next() {
            Some((&(e, v), later)) => Err(format!(
                "replica {} confirms reads as primary of view {view} of epoch {epoch}, though replica {} served view {v} of epoch {e}",
                replica.0, later.0
            )),
            None => Ok(()),
        }
    }

    /// `replica` was told whether its record at `at` was kept, or that it
    /// cannot tell.
    pub fn outcome(&mut self, replica: ReplicaId, at: u64, record: Vec<u8>, kept: Option<bool>) {
        self.outcomes.push(Outcome { replica, at, record, kept });
    }

    /// At the end of a run, every outcome must be as the committed log has
    /// it, but one unknown, which says nothing.
    pub fn check_outcomes(&self) -> Result<(), Violation> {
        for o in &self.outcomes {
            let Some(committed) = self.committed.get(usize::try_from(o.at - 1).unwrap()) else {
                return Err(format!("replica {} was told of its record at {}, past the committed log", o.replica.0, o.at));
            };
            if o.kept.is_some_and(|kept| (committed == &o.record) != kept) {
                return Err(format!("replica {} was told its record at {} was kept: {:?}, wrongly", o.replica.0, o.at, o.kept));
            }
        }
        Ok(())
    }

    /// How many outcomes were told.
    pub fn outcomes(&self) -> usize {
        self.outcomes.len()
    }

    /// The last epoch and view a primary served.
    pub fn last_served(&self) -> (u64, u64) {
        self.primaries.keys().next_back().copied().unwrap_or((0, 0))
    }
}
