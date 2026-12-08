//! \[EXTENSION\] (RULES.md D3777) The decisions of transactions over ranges,
//! as their anchor ranges keep them for branches that did not hear them.
//! This is the presumed abort protocol of two-phase commit [Mohan, Lindsay
//! and Obermarck, "Transaction Management in the R* Distributed Database
//! Management System", ACM TODS 11(4), 1986]. The anchor's branch is the
//! coordinator's own. Its commit record, which names the other ranges in
//! its prepare record, is the decision, made durable before any other
//! branch is told to commit. Once every other branch has learned it, an
//! end record (`Change::Forgotten`) lets it go. A transaction the anchor
//! keeps no record of rolled back, or will: it is not committing here,
//! so it never commits.
//!
//! A branch that hears no decision over its link, the link lost, asks the
//! anchor range (`Database::branch_outcome`). The anchor answers committed
//! while it keeps the decision, not yet decided while the transaction is
//! committing here or its branch is prepared, and else rolled back. The
//! branch tells the anchor once it has committed (`Database::branch_learned`),
//! and only then has it learned the decision. One whose commit fails, or
//! whose word is lost, asks again and is answered as before (RULES.md
//! D4237).

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use super::{Branches, Decided};
use crate::span::wire::Decision;
use crate::sync::lock;
use crate::txn::Timestamp;
use crate::vector::random::Random;

/// \[EXTENSION\] A transaction a session of this database is committing as
/// its coordinator. While it is held, an outcome asked of it is not yet
/// decided, so none is presumed rolled back before it is.
pub(crate) struct Coordinating<'b> {
    branches: &'b Branches,
    name: Vec<u8>,
}

impl Drop for Coordinating<'_> {
    fn drop(&mut self) {
        if let Ok(mut coordinating) = lock(&self.branches.coordinating) {
            coordinating.remove(&self.name);
        }
    }
}

impl Branches {
    /// Notes the transaction `name` as committing here, until what it
    /// gives is dropped.
    pub(crate) fn coordinating(&self, name: &[u8]) -> Coordinating<'_> {
        if let Ok(mut coordinating) = lock(&self.coordinating) {
            coordinating.insert(name.to_vec());
        }
        Coordinating { branches: self, name: name.to_vec() }
    }

    /// Keeps the decision of the transaction `name`, committed at global
    /// timestamp `global`, for its branches on `ranges`.
    pub(crate) fn decide(&self, name: &[u8], global: Timestamp, ranges: &[u64]) {
        if let Ok(mut decided) = lock(&self.decided) {
            decided.insert(name.to_vec(), Decided { global, awaiting: ranges.iter().copied().collect(), since: Instant::now() });
        }
    }

    /// Notes that the branch of the transaction `name` on `range` learned
    /// its decision. It gives the decision kept, if one is, and whether
    /// every branch has now learned it, which lets it go.
    pub(crate) fn learned(&self, name: &[u8], range: u64) -> Option<(Timestamp, bool)> {
        let mut decided = lock(&self.decided).ok()?;
        let kept = decided.get_mut(name)?;
        kept.awaiting.remove(&range);
        let (global, all) = (kept.global, kept.awaiting.is_empty());
        if all {
            decided.remove(name);
        }
        Some((global, all))
    }

    /// Lets go of the decision of the transaction `name`, as its end
    /// record says.
    pub(crate) fn forget(&self, name: &[u8]) {
        if let Ok(mut decided) = lock(&self.decided) {
            decided.remove(name);
        }
    }

    /// What the anchor answers a branch asking the decision of the
    /// transaction `name`, as the module's documentation says. Asking
    /// learns nothing, as the branch has yet to commit (RULES.md D4237).
    pub(crate) fn outcome(&self, name: &[u8]) -> Decision {
        if let Some(global) = lock(&self.decided).ok().and_then(|decided| decided.get(name).map(|d| d.global)) {
            return Decision::Committed(global);
        }
        // A decision is kept before its branch is let go (`ended`), so one
        // not kept above and not held here was not committed then.
        let held = lock(&self.held).map_or(true, |held| held.contains_key(name));
        let committing = lock(&self.coordinating).map_or(true, |c| c.contains(name));
        // One left by the log read and not yet held again is no rollback
        // (RULES.md D4301).
        if held || committing || self.pending_again(name) { Decision::Undecided } else { Decision::Aborted }
    }

    /// The decisions kept, for a checkpoint's image: each transaction's
    /// name, global timestamp and the ranges yet to learn it.
    pub(crate) fn decisions(&self) -> Vec<(Vec<u8>, Timestamp, Vec<u64>)> {
        lock(&self.decided).map_or_else(
            |_| Vec::new(),
            |decided| decided.iter().map(|(name, d)| (name.clone(), d.global, d.awaiting.iter().copied().collect())).collect(),
        )
    }

    /// \[EXTENSION\] The decisions kept here whose transaction no session
    /// is committing now, each with the ranges yet to learn it, which its
    /// anchor asks (RULES.md D4299).
    pub(crate) fn unlearned(&self) -> Vec<(Vec<u8>, Vec<u64>)> {
        let committing = lock(&self.coordinating).map(|c| c.clone()).unwrap_or_default();
        lock(&self.decided).map_or_else(
            |_| Vec::new(),
            |decided| {
                decided
                    .iter()
                    .filter(|(name, d)| !committing.contains(*name) && !d.awaiting.is_empty())
                    .map(|(name, d)| (name.clone(), d.awaiting.iter().copied().collect()))
                    .collect()
            },
        )
    }

    /// Takes `kept`, an image's decisions, in place of any kept.
    pub(crate) fn restore(&self, kept: &[(Vec<u8>, Timestamp, Vec<u64>)]) {
        if let Ok(mut decided) = lock(&self.decided) {
            *decided = kept
                .iter()
                .map(|(name, global, ranges)| {
                    (name.clone(), Decided { global: *global, awaiting: ranges.iter().copied().collect(), since: Instant::now() })
                })
                .collect();
        }
    }

    /// Notes the branch `name`, if it is kept, as one with no link to tell
    /// it its decision.
    pub(crate) fn unserve(&self, name: &[u8]) {
        let held = lock(&self.held).is_ok_and(|held| held.contains_key(name));
        if held && let Ok(mut unserved) = lock(&self.unserved) {
            unserved.insert(name.to_vec());
        }
    }

    /// The branches kept with no link to tell them their decision.
    pub(crate) fn unserved(&self) -> BTreeSet<Vec<u8>> {
        lock(&self.unserved).map(|u| u.clone()).unwrap_or_default()
    }

    /// `unserved`, the earliest prepared first, so a branch is asked after
    /// each that would be before it in the global order (RULES.md D4303).
    pub(crate) fn unserved_oldest(&self) -> Vec<Vec<u8>> {
        let unserved = self.unserved();
        let held = lock(&self.held);
        let time = |name: &Vec<u8>| held.as_ref().ok().and_then(|held| held.get(name)).map_or(u64::MAX, |b| b.time);
        let mut oldest: Vec<(u64, Vec<u8>)> = unserved.into_iter().map(|name| (time(&name), name)).collect();
        oldest.sort();
        oldest.into_iter().map(|(_, name)| name).collect()
    }

    /// \[DESIGN\] The wait before the next round of asking, after a round
    /// that left a branch undecided: drawn evenly from `least` to a
    /// ceiling of `least` doubled once for each such round in a row, held
    /// to `most`. Capped exponential back-off with full jitter, after
    /// Metcalfe and Boggs, "Ethernet: Distributed Packet Switching for
    /// Local Computer Networks" (Communications of the ACM 19(7), 1976),
    /// so the branches of many ranges an anchor's crash left prepared do
    /// not ask it all in step. The sequence is seeded once by `seed`.
    pub(crate) fn next_wait(&self, (least, most): (Duration, Duration), seed: u64) -> Duration {
        let Ok(mut asking) = lock(&self.asking) else { return most };
        let (rounds, random) = &mut *asking;
        let ceiling = least.saturating_mul(1_u32.checked_shl(*rounds).unwrap_or(u32::MAX)).min(most).max(least);
        *rounds = rounds.saturating_add(1);
        let spread = u64::try_from(ceiling.saturating_sub(least).as_micros()).unwrap_or(u64::MAX);
        let drawn = random.get_or_insert_with(|| Random::new(seed)).next().checked_rem(spread.saturating_add(1)).unwrap_or(0);
        least.saturating_add(Duration::from_micros(drawn))
    }

    /// Begins the back-off again, as every branch kept learned its
    /// decision.
    pub(crate) fn calm(&self) {
        if let Ok(mut asking) = lock(&self.asking) {
            asking.0 = 0;
        }
    }
}
