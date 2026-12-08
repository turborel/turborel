//! \[DESIGN\] A primary's reads confirmed by a lease (RULES.md D1417). A
//! primary cut off from its group must not serve reads of a state a new
//! view has since changed. Each heartbeat's COMMIT carries its beat, the
//! tick of the primary it was sent at, and every backup normal in the
//! view echoes it in a PREPAREOK. The beat a quorum has echoed, the
//! primary's own now among them, is a moment at which a quorum followed
//! its view. Reads stay confirmed for `lease_ticks` from it, and the
//! driver is told how long (`Output::Lease`).
//!
//! It holds because a backup that has heard from its primary within a view
//! timeout takes no part in a view change another replica starts
//! (`follows`). A later view needs a quorum, which shares a replica with
//! the quorum that echoed the beat. That replica takes part only a view
//! timeout after it heard the beat, which was after it was sent. The lease
//! is shorter than the view timeout, by a margin for clocks that run at
//! different rates, so it lapses first. The primary itself, made again or
//! giving its view up, is followed into the next view at once, and it
//! confirms nothing more.
//!
//! A primary no quorum answered for two view timeouts of the ticks it took
//! in time, since a quorum last echoed a beat or since it entered its view,
//! falls silent (RULES.md D4182). The first is as long as a link may stay
//! silent before it is dropped and made again (RULES.md D4060), and the
//! second leaves the link that time to be made, so a primary whose links
//! were only slow to be made again does not fall silent. It sends no heartbeat and no PREPARE
//! until a quorum's echo moves again or it leaves the view, as a
//! leader that misses a majority's answers for an election timeout steps
//! down in Ongaro's "Consensus: Bridging Theory and Practice", section 6.2.
//! A backup that hears only it then stops hearing it, and so no longer
//! holds to the view a member reaching a quorum asks to leave. Silence
//! only withholds frames, so the lease's argument above is unchanged. A
//! primary a quorum answers never falls silent, so one member cut off
//! alone moves nothing still. A silent primary beats again once the
//! members whose RECOVERY it answered make a quorum with itself, as each
//! reached it and holds its view (RULES.md D4280).

use std::collections::BTreeSet;

use super::{Status, Vr};
use crate::{Output, ReplicaId};

/// \[DESIGN\] A primary's count toward its silence (RULES.md D4182,
/// D4280). It is the beat a quorum echoed as last seen, the ticks taken in
/// time since it moved, the view began or a quorum recovered from it, and
/// the members whose RECOVERY it answered since then.
#[derive(Debug, Default)]
pub(super) struct Unanswered {
    seen: Option<u64>,
    ticks: u64,
    recovered: BTreeSet<ReplicaId>,
}

/// \[DESIGN\] The view timeouts of no quorum's answer after which a
/// primary falls silent, one a link may stay silent and one for it to be
/// made again (RULES.md D4182, D4060).
const SILENT_VIEW_TIMEOUTS: u64 = 2;

/// \[DESIGN\] Ticks a primary's reads stay confirmed from the beat a
/// quorum last echoed, by default. It is half of `VIEW_TIMEOUT_TICKS`, so a
/// lease lapses before a view change can begin even where the primary's
/// clock runs at half the rate of the backups'.
pub const LEASE_TICKS: u64 = 5;

impl Vr {
    /// The beat a COMMIT sent now carries, this tick.
    pub(super) fn beat_now(&self) -> u64 {
        self.timers.now
    }

    /// The beat `beat` echoed by `backup` in this view, kept if it is the
    /// highest it echoed.
    pub(super) fn echoed(&mut self, backup: ReplicaId, beat: u64) {
        if beat == 0 {
            return;
        }
        let kept = self.lead.beats.entry(backup).or_default();
        *kept = beat.max(*kept);
    }

    /// The tick its reads are confirmed until. For a primary normal in its
    /// view it is `lease_ticks` from the latest beat a quorum echoed, its
    /// own now counted. For a group of one, which no other view can
    /// supersede, it never passes. For any other replica it is none, 0.
    fn lease_until(&self) -> u64 {
        if self.status != Status::Normal || !self.is_primary() {
            return 0;
        }
        if self.quorum() <= 1 {
            return u64::MAX;
        }
        self.quorum_beat().map_or(0, |confirmed| confirmed.saturating_add(self.options.lease_ticks))
    }

    /// The latest beat a quorum of the view echoed, its own now counted, if
    /// any (RULES.md D1417, D1620).
    pub(super) fn quorum_beat(&self) -> Option<u64> {
        let mut beats: Vec<u64> = self.others().into_iter().filter_map(|backup| self.lead.beats.get(&backup).copied()).collect();
        beats.push(self.timers.now);
        beats.sort_unstable_by(|a, b| b.cmp(a));
        beats.get(self.quorum().saturating_sub(1)).copied().filter(|&beat| beat != 0)
    }

    /// Tells the driver how many ticks from now its reads are confirmed,
    /// whenever that moved. It tells 0 once they are not, and `u64::MAX`
    /// for a lease that never lapses.
    pub(super) fn tell_lease(&mut self, out: &mut Vec<Output>) {
        let until = self.lease_until();
        if until == self.leased {
            return;
        }
        self.leased = until;
        let ticks = if until == u64::MAX { u64::MAX } else { until.saturating_sub(self.timers.now) };
        out.push(Output::Lease { ticks });
    }

    /// \[DESIGN\] Counts a tick this primary took toward its quorum's
    /// silence, if `counted`, one taken in time (RULES.md D4182, D1624). The
    /// count starts again whenever the beat a quorum echoed moves.
    pub(super) fn count_unanswered(&mut self, counted: bool) {
        let confirmed = self.quorum_beat();
        let count = &mut self.lead.unanswered;
        if confirmed == count.seen {
            count.ticks = count.ticks.saturating_add(u64::from(counted));
        } else {
            *count = Unanswered { seen: confirmed, ..Unanswered::default() };
        }
    }

    /// \[DESIGN\] Counts `member`, whose RECOVERY this replica answered, if
    /// it is a primary normal in its view (RULES.md D4280). Once the members
    /// so answered since the count last started make a quorum with itself,
    /// the count starts again, as at a quorum's echo, and a primary fallen
    /// silent beats again. A member recovered from it is normal in its view
    /// and echoes the beats it is sent. Sent none, it would time the primary
    /// out and move the group to the next view.
    pub(super) fn answered_recovery(&mut self, member: ReplicaId) {
        if self.status != Status::Normal || !self.is_primary() {
            return;
        }
        let quorum = self.quorum();
        let count = &mut self.lead.unanswered;
        count.recovered.insert(member);
        if count.recovered.len().saturating_add(1) >= quorum {
            count.ticks = 0;
            count.recovered.clear();
        }
    }

    /// \[DESIGN\] Whether this primary has fallen silent, no quorum having
    /// answered it for two view timeouts of the ticks it took in time
    /// (RULES.md D4182).
    pub(super) fn lapsed(&self) -> bool {
        self.lead.unanswered.ticks >= self.options.view_timeout_ticks.saturating_mul(SILENT_VIEW_TIMEOUTS)
    }

    /// Whether this replica, a backup normal in its view, heard from its
    /// primary within a view timeout, and so takes no part in a view change
    /// `starter` begins. That is so unless `starter` is that primary, which
    /// gives its view up itself.
    pub(super) fn follows(&self, starter: ReplicaId) -> bool {
        let backup = self.status == Status::Normal && !self.is_primary();
        backup && self.timers.heard < self.options.view_timeout_ticks && starter != self.primary_of(self.view)
    }
}

#[cfg(test)]
mod tests;
