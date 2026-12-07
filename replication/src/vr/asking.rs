//! \[DESIGN\] A replica asks the others before it changes views (RULES.md
//! D1620). [VRR §4.2] has a replica that "notices the need for a view
//! change" by its own timer advance its view-number and send STARTVIEWCHANGE
//! at once. Then a replica that alone does not hear its primary, as its
//! links are one-sided or it runs slowly, climbs from view to view by
//! itself. Each STARTVIEWCHANGE it sends deposes a primary the rest of the
//! group follows, and a member made again climbs so from the view it
//! persisted. Here a replica whose timer runs out sends ASKCHANGE for the
//! next view to every other member, and each answers CHANGEANSWER. One is
//! willing unless it holds to its view (`holds_view`). That is a backup, or
//! one fetching the log, that heard from its primary within a view
//! timeout, or a primary a quorum followed within one. Only once a quorum
//! is willing, this replica counted, does it start the view change. An
//! ASKCHANGE for the view it asks for counts as willing too. While its
//! primary stays silent it asks again at each heartbeat, counting the
//! answers afresh, its view-number unchanged.
//!
//! An answer not willing tells the answerer's view. One normal in a view
//! later than this replica's, or in the view this replica is changing to,
//! is a later view heard of. So a member made again learns the group's
//! view from any other member and fetches its log (`later_view`), as [VRR
//! §5.2] has a replica that "has heard about a later view" do.
//!
//! Asking writes nothing and promises nothing. The view change it may lead
//! to is [VRR §4.2]'s own, its view-number written first (D57), and a
//! replica that hears its primary still takes no part in it (D1417).
//!
//! A member whose link does not speak asked view changes, of a build
//! without them, is never sent ASKCHANGE, and counts as willing while a
//! frame of it came within a view timeout (D1682). Such a member changes
//! views as [VRR §4.2] has it, by its own timer, so it is as willing as its
//! build lets it be, and the asking of the others never waits for an answer
//! it cannot give. One silent for longer, down or cut off, or not heard by
//! a replica itself cut off, counts as nothing, so a lone replica never
//! reaches a quorum by it. Should the primary be lost, such a member times
//! out by itself and its STARTVIEWCHANGE starts the change. A replica none
//! of whose others speaks asked view changes asks no one, and counts each
//! willing, so it changes views by its own timer as such a member does.

use std::collections::{BTreeMap, BTreeSet};

use super::frame::{AskChange, ChangeAnswer, Message};
use super::{Status, Vr};
use crate::capabilities::ASKED_CHANGES;
use crate::{Capabilities, Output, ReplicaId};

/// What a replica whose primary went silent asked of the others.
#[derive(Debug, Default)]
pub(super) struct Asking {
    /// The view it asks to change to, 0 while it asks nothing.
    view: u64,
    /// The others willing to change to it, since it last asked.
    willing: BTreeSet<ReplicaId>,
    /// \[DESIGN\] The members whose links do not speak asked view
    /// changes, kept as it asks again (RULES.md D1682).
    unasked: BTreeSet<ReplicaId>,
    /// \[DESIGN\] The tick of `Timers::now` each member was last heard at
    /// (RULES.md D1682).
    heard: BTreeMap<ReplicaId, u64>,
}

impl Asking {
    /// \[DESIGN\] Notes what the link to `member` speaks (RULES.md
    /// D1682).
    pub(super) fn spoken(&mut self, member: ReplicaId, capabilities: Capabilities) {
        if capabilities.has(ASKED_CHANGES) {
            self.unasked.remove(&member);
        } else {
            self.unasked.insert(member);
        }
    }

    /// \[DESIGN\] Notes that a frame of `member` came at tick `now`
    /// (RULES.md D1682).
    pub(super) fn heard_from(&mut self, member: ReplicaId, now: u64) {
        self.heard.insert(member, now);
    }

    /// Whether `member` was heard within `within` ticks of `now`.
    fn lately(&self, member: ReplicaId, (now, within): (u64, u64)) -> bool {
        self.heard.get(&member).is_some_and(|&at| now.saturating_sub(at) < within)
    }

    /// Asks nothing, its members unasked kept.
    fn ended(&mut self) {
        (self.view, self.willing) = (0, BTreeSet::new());
    }
}

impl Vr {
    /// Its primary not heard within a view timeout, it asks every other
    /// member to change to the next view. It asks as its timer first runs
    /// out and at each `beat` after, and starts the change once a quorum is
    /// willing.
    pub(super) fn ask_change(&mut self, beat: bool, out: &mut Vec<Output>) {
        let view = self.view.saturating_add(1);
        let first = self.timers.heard == self.options.view_timeout_ticks;
        if first || beat {
            let (asked, unasked): (Vec<ReplicaId>, Vec<ReplicaId>) =
                self.others().into_iter().partition(|m| !self.asking.unasked.contains(m));
            // A replica with no member to ask changes views by its own timer,
            // as [VRR §4.2] has it and a member of an older build does.
            let (timing, none_asked) = ((self.timers.now, self.options.view_timeout_ticks), asked.is_empty());
            let lately: BTreeSet<ReplicaId> = unasked.into_iter().filter(|&m| none_asked || self.asking.lately(m, timing)).collect();
            (self.asking.view, self.asking.willing) = (view, lately);
            for to in asked {
                self.send(to, &Message::AskChange(AskChange { view, replica: self.me }), out);
            }
        }
        self.change_if_willing(out);
    }

    /// An ASKCHANGE, answered. The asker counts as willing toward this
    /// replica's own asking for the same view. \[DESIGN\] One asking for a
    /// view past the next is itself in a view later than this replica's,
    /// as a replica asks only for the view after its own. A primary normal
    /// in an earlier view gives its view up to the asker's, as it does on
    /// that view's STARTVIEWCHANGE, so a member left in a later view, its
    /// change never formed, rejoins the group (RULES.md D4184).
    pub(super) fn on_ask_change(&mut self, m: AskChange, out: &mut Vec<Output>) {
        let later = m.view.saturating_sub(1);
        if later > self.view && self.status == Status::Normal && self.is_primary() {
            self.start_view_change(later, out);
        }
        let willing = m.view > self.view && !self.holds_view();
        if willing && m.view == self.asking.view {
            self.asking.willing.insert(m.replica);
        }
        let normal = self.status == Status::Normal;
        let answer = ChangeAnswer { view: m.view, replica: self.me, willing, current: self.view, normal };
        self.send(m.replica, &Message::ChangeAnswer(answer), out);
        self.change_if_willing(out);
    }

    /// A CHANGEANSWER to this replica's asking. One willing is counted. One
    /// not willing, normal in a later view or in the view this replica is
    /// changing to, has it learn that view.
    pub(super) fn on_change_answer(&mut self, m: ChangeAnswer, out: &mut Vec<Output>) {
        // A view asked for is past view 0, so none answers no asking.
        if m.view != self.asking.view {
            return;
        }
        if m.willing {
            self.asking.willing.insert(m.replica);
            return self.change_if_willing(out);
        }
        if m.normal && self.behind(m.current) {
            self.asking.ended();
            self.later_view(m.current, out);
        }
    }

    /// Whether view `current`, which another member is normal in, is later
    /// than this replica's, or the one it is changing to.
    fn behind(&self, current: u64) -> bool {
        let changing = self.status == Status::ViewChange;
        current > self.view || (current == self.view && changing)
    }

    /// Starts the view change asked for once a quorum is willing, this
    /// replica counted, while its primary is still not heard.
    fn change_if_willing(&mut self, out: &mut Vec<Output>) {
        let timed_out = self.timers.heard >= self.options.view_timeout_ticks;
        let asked = self.asking.view == self.view.saturating_add(1);
        if timed_out && asked && self.asking.willing.len().saturating_add(1) >= self.quorum() {
            let view = self.asking.view;
            self.asking.ended();
            self.start_view_change(view, out);
        }
    }

    /// Whether it holds to its view, and so is not willing to change. A
    /// backup normal in its view, or one fetching its log, does while it
    /// heard from its primary within a view timeout. A primary normal in
    /// its view does for a view timeout after it entered it, and while a
    /// quorum, itself counted, echoed a beat sent within one (`vr/lease.rs`).
    fn holds_view(&self) -> bool {
        let timeout = self.options.view_timeout_ticks;
        match self.status {
            Status::Normal if self.is_primary() => {
                let entered = self.timers.now.saturating_sub(self.lead.began) < timeout;
                let echoed = self.quorum_beat().is_some_and(|beat| self.timers.now.saturating_sub(beat) < timeout);
                entered || echoed
            }
            Status::Normal | Status::Transfer => self.timers.heard < timeout,
            Status::ViewChange | Status::Recovering | Status::Leaving | Status::Removed => false,
        }
    }
}

#[cfg(test)]
mod tests;
