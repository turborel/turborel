//! \[EXTENSION\] A primary's view handed to a member it is asked for, as
//! ALTER DATABASE REPLICATION PRIMARY TO asks (RULES.md D1490). VR moves
//! the primary only by a view change [VRR §4.2], and "the primary is chosen
//! round-robin" by view-number [VRR §4]. So the primary gives its view up
//! for the first later view whose primary is the member asked, by a view
//! change it starts itself. Its backups join that one at once, as they
//! join any their primary starts (`follows`, RULES.md D1417), and the
//! member completes it as any new primary does.
//!
//! \[DESIGN\] Before it gives its view up, the primary appends nothing
//! more and waits until the member holds every record it appended, all
//! committed. So no commit is left in doubt, and the member's log, of the
//! latest view normal and the longest, is one a view change may choose. It
//! waits a view timeout at most, and is then refused, serving on. A member
//! not heard within a lease, or not holding every record committed as it
//! is asked, is refused at once.
//!
//! As it gives its view up it stops serving, its lease none and its
//! database deposed, in the step that sends its STARTVIEWCHANGE, so before
//! the member can serve. A view change that fails midway, as the member is
//! lost, ends as any does. Its timers run out and the next view by number
//! is tried, whose primary may be another member.

use super::Vr;
use crate::{HandOver, Output, ReplicaId};

/// A hand-over asked and not yet begun.
#[derive(Debug, Clone, Copy)]
pub(super) struct Handing {
    /// The member asked.
    to: ReplicaId,
    /// The tick it was asked at.
    since: u64,
}

impl Vr {
    /// `Input::HandOver`, primacy asked for `to`. It is refused at once if
    /// this replica serves as no primary, reconfigures or hands over
    /// already, if `to` is no member or is this replica, or if `to` was not
    /// heard within a lease holding every record committed. Otherwise it
    /// begins once `to` holds every record (`check_handing`).
    pub(super) fn hand_over(&mut self, to: ReplicaId, out: &mut Vec<Output>) {
        let refused = if !self.lead.serving || self.reconfiguring() || self.lead.handing.is_some() {
            Some(HandOver::NotServing)
        } else if !self.members.contains(&to) {
            Some(HandOver::NoMember)
        } else if to == self.me {
            Some(HandOver::Primary)
        } else if !self.heard_holding(to) {
            Some(HandOver::Behind)
        } else {
            None
        };
        if let Some(refusal) = refused {
            out.push(Output::HandOver(refusal));
            return;
        }
        self.lead.handing = Some(Handing { to, since: self.timers.now });
        self.check_handing(out);
    }

    /// Whether `member` echoed a beat within a lease, so it is normal in
    /// this view now, and acknowledged every record committed.
    fn heard_holding(&self, member: ReplicaId) -> bool {
        let beat = self.lead.beats.get(&member).copied().unwrap_or(0);
        let acked = self.lead.acked.get(&member).copied().unwrap_or(0);
        let heard = beat > 0 && beat.saturating_add(self.options.lease_ticks) >= self.timers.now;
        heard && acked >= self.commit
    }

    /// The hand-over asked, if one is. It begins once its member holds
    /// every record this replica appended, all committed. The replica's
    /// reads are then confirmed no more, and it starts the view change to
    /// the member's next view, deposed as it starts it. It is refused once
    /// a view timeout has passed, the replica serving on.
    pub(super) fn check_handing(&mut self, out: &mut Vec<Output>) {
        let Some(handing) = self.lead.handing else { return };
        if self.drained(handing.to) {
            self.lead.handing = None;
            let view = self.view_of(handing.to);
            out.push(Output::HandOver(HandOver::Begun { view }));
            self.leased = 0;
            out.push(Output::Lease { ticks: 0 });
            return self.start_view_change(view, out);
        }
        if self.timers.now.saturating_sub(handing.since) >= self.options.view_timeout_ticks {
            self.lead.handing = None;
            out.push(Output::HandOver(HandOver::Behind));
        }
    }

    /// Whether every record this replica appended is committed and held
    /// durably by `member`.
    fn drained(&self, member: ReplicaId) -> bool {
        let op = self.op();
        self.commit >= op && self.lead.acked.get(&member).is_some_and(|&acked| acked >= op)
    }

    /// The first view after this one whose primary is `member`, as the
    /// views go round the members in order [VRR §4].
    pub(super) fn view_of(&self, member: ReplicaId) -> u64 {
        let count = u64::try_from(self.members.len()).unwrap_or(u64::MAX);
        let index = self.members.iter().position(|&m| m == member).and_then(|i| u64::try_from(i).ok()).unwrap_or(0);
        let now = self.view.checked_rem(count).unwrap_or(0);
        let ahead = index.saturating_add(count).saturating_sub(now).checked_rem(count).unwrap_or(0);
        self.view.saturating_add(if ahead == 0 { count } else { ahead })
    }

    /// What every step ends with. A hand-over asked is looked at, a primary
    /// ready begins to serve, and its lease is told.
    pub(super) fn after_step(&mut self, out: &mut Vec<Output>) {
        self.check_handing(out);
        self.serve(out);
        self.tell_lease(out);
        self.tell_rejoined(out);
    }
}
