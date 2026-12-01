//! \[EXTENSION\] How far each member of the group lags its primary, as a
//! node's INFORMATION_SCHEMA.REPLICAS shows it (RULES.md D1489). Only a
//! primary in its view's normal status knows, from what each member
//! acknowledged it holds (`Consensus::progress`).
//!
//! The lag in positions is the primary's last position less the member's,
//! read as REPLICAS is. The lag in time is measured at the driver's ticks,
//! with one mark a member. A measurement begins, while the member lacks
//! records, at the primary's last position and the instant it is seen. It
//! ends once the member holds that position, and the next begins then. So
//! the lag in time is how long ago the primary had appended a record the
//! member still lacks, at most twice the true lag of a member that keeps
//! up and growing for one that does not. A member that lacks nothing lags
//! by none.

use std::collections::BTreeMap;
use std::sync::PoisonError;
use std::time::Instant;

use super::{Core, Driver};
use crate::{Lsn, ReplicaId};

/// Each member's measurement under way: the position it is to reach, and
/// when it began.
#[derive(Debug, Default)]
pub(super) struct Lags(BTreeMap<ReplicaId, (Lsn, Instant)>);

/// \[EXTENSION\] A member's lag behind the primary (RULES.md D1489).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lag {
    /// The positions it lacks of those the primary holds.
    pub positions: u64,
    /// The milliseconds of the measurement under way, 0 if it lacks none.
    pub millis: u64,
}

impl Lags {
    /// The marks moved on as `progress`, the primary's last position and
    /// each member's, says at `now`. A primary that does not know forgets
    /// them.
    pub(super) fn measure(&mut self, progress: Option<(Lsn, Vec<(ReplicaId, Lsn)>)>, now: Instant) {
        let Some((last, members)) = progress else {
            self.0.clear();
            return;
        };
        self.0.retain(|m, _| members.iter().any(|(member, _)| member == m));
        for (member, held) in members {
            let reached = self.0.get(&member).is_none_or(|&(target, _)| held >= target);
            if held >= last {
                self.0.remove(&member);
            } else if reached {
                self.0.insert(member, (last, now));
            }
        }
    }

    /// The lag of each member of `progress`, the primary's own position
    /// and each member's, at `now`.
    fn of(&self, (last, members): (Lsn, Vec<(ReplicaId, Lsn)>), now: Instant) -> BTreeMap<ReplicaId, Lag> {
        let lag = |member: &ReplicaId, held: Lsn| {
            let since = self.0.get(member).filter(|_| held < last).map(|&(_, began)| now.saturating_duration_since(began));
            let millis = since.map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
            Lag { positions: last.0.saturating_sub(held.0), millis }
        };
        members.into_iter().map(|(member, held)| (member, lag(&member, held))).collect()
    }
}

impl Core {
    /// The marks of the lags moved on, at a tick.
    pub(super) fn measure_lags(&mut self) {
        let progress = self.consensus.progress();
        self.lags.measure(progress, Instant::now());
    }
}

impl Driver {
    /// \[EXTENSION\] Each other member's lag behind this node, if it is a
    /// primary that knows them (RULES.md D1489).
    pub fn lags(&self) -> Option<BTreeMap<ReplicaId, Lag>> {
        let core = self.core.lock().unwrap_or_else(PoisonError::into_inner);
        let progress = core.consensus.progress()?;
        Some(core.lags.of(progress, Instant::now()))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    /// Verifies: [EXTENSION] RULES.md D1489. A member behind begins a
    /// measurement at the primary's last position. It goes on while the
    /// member lacks that position, though it moves, and the next begins
    /// once it holds it. A member that lacks nothing lags by none, and a
    /// node that knows no progress forgets the marks. MC/DC of a mark moved
    /// on is the member caught up against reached against neither.
    #[test]
    fn a_members_lag_is_measured_from_a_mark_it_has_to_reach() {
        let (b, c) = (ReplicaId(2), ReplicaId(3));
        let t0 = Instant::now();
        let at = |ms: u64| t0.checked_add(Duration::from_millis(ms)).unwrap();
        let mut lags = Lags::default();
        lags.measure(Some((Lsn(10), vec![(b, Lsn(10)), (c, Lsn(4))])), at(0));
        lags.measure(Some((Lsn(12), vec![(b, Lsn(10)), (c, Lsn(8))])), at(30));
        let shown = lags.of((Lsn(12), vec![(b, Lsn(10)), (c, Lsn(8))]), at(50));
        assert_eq!(shown[&b], Lag { positions: 2, millis: 20 }, "behind from the second mark");
        assert_eq!(shown[&c], Lag { positions: 4, millis: 50 }, "not yet at the first mark");
        lags.measure(Some((Lsn(14), vec![(b, Lsn(12)), (c, Lsn(14))])), at(60));
        let later = lags.of((Lsn(14), vec![(b, Lsn(12)), (c, Lsn(14))]), at(70));
        assert_eq!(later[&b], Lag { positions: 2, millis: 10 }, "the mark reached, the next begun");
        assert_eq!(later[&c], Lag { positions: 0, millis: 0 }, "caught up");
        lags.measure(None, at(80));
        assert!(lags.0.is_empty(), "forgotten");
    }
}
