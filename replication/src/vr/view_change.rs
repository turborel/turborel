//! \[EXTENSION\] VR's view change [VRR §4.2]. "View changes are used to
//! mask failures of the primary." Its correctness condition is that "every
//! operation that has been executed by means of an up-call to the service
//! code at one of the replicas must survive into the new view in the same
//! order selected for it at the time it was executed."
//!
//! \[DESIGN\] As a departure, the DOVIEWCHANGE and STARTVIEW messages carry
//! the sender's window of the log (RULES.md D57, log retention), the
//! records after the position it let go through, as [VRR §5.3]'s suffix.
//! A replica the window does not reach fetches a state transfer
//! (`vr/transfer.rs`).

use std::collections::{BTreeMap, BTreeSet};

use super::frame::{DoViewChange, Marks, Message, StartView, StartViewChange};
use super::{Lead, Status, Vr};
use crate::{Lsn, Output, Record, ReplicaEvent, ReplicaId};

/// A DOVIEWCHANGE's log, a window after `after`, its marks, and numbers.
#[derive(Debug, Clone, Default)]
pub(super) struct Candidate {
    after: u64,
    log: Vec<Record>,
    marks: Marks,
    normal_view: u64,
    op: u64,
    commit: u64,
}

/// What a view change has gathered, for the view-number it is in.
#[derive(Debug, Default)]
pub(super) struct Change {
    /// Whether this replica started it, and so may take part in it. One
    /// made again from its journal waits for the next (`Vr::restart`).
    pub(super) open: bool,
    /// The replicas STARTVIEWCHANGE came from.
    pub(super) started: BTreeSet<ReplicaId>,
    /// Whether this replica sent its DOVIEWCHANGE.
    pub(super) done: bool,
    /// The new primary's DOVIEWCHANGEs, by replica. Only those of the
    /// best log held so far keep their logs (RULES.md D3302).
    pub(super) candidates: BTreeMap<ReplicaId, Candidate>,
    /// \[DESIGN\] The DOVIEWCHANGE this replica sent, encoded once in the
    /// epoch it names, and sent again as the same bytes at each heartbeat
    /// until the view starts (RULES.md D3302).
    pub(super) sent: Option<(u64, Record)>,
}

impl Change {
    /// \[DESIGN\] The bytes of the other members' logs it holds, which
    /// the window of replica `me` does not share (RULES.md D3308).
    pub(super) fn held_beyond(&self, me: ReplicaId) -> usize {
        let held = self.candidates.iter().filter(|(from, _)| **from != me).flat_map(|(_, c)| c.log.iter());
        held.fold(0_usize, |bytes, record| bytes.saturating_add(record.len()))
    }
}

impl Vr {
    /// "A replica i that notices the need for a view change advances its
    /// view-number, sets its status to view-change, and sends a
    /// ⟨STARTVIEWCHANGE v, i⟩ message to the all other replicas, where v
    /// identifies the new view" [VRR §4.2 step 1]. \[DESIGN\] It writes its
    /// view-number first (D57), so it never takes a PREPARE of an earlier
    /// view again, even after a crash.
    pub(super) fn start_view_change(&mut self, view: u64, out: &mut Vec<Output>) {
        self.depose(out);
        self.view = view;
        self.status = Status::ViewChange;
        self.lead = Lead::default();
        self.change = Change { open: true, ..Change::default() };
        self.timers.heard = 0;
        self.asked = None;
        self.persist_state(out);
        self.send_view_change(out);
    }

    /// A STARTVIEWCHANGE to every other replica, and once enough have come,
    /// a DOVIEWCHANGE.
    pub(super) fn send_view_change(&mut self, out: &mut Vec<Output>) {
        let start = Message::StartViewChange(StartViewChange { view: self.view, replica: self.me });
        self.broadcast(&start, out);
        self.check_started(out);
    }

    /// "A replica notices the need for a view change either based on its
    /// own timer, or because it receives a STARTVIEWCHANGE or DOVIEWCHANGE
    /// message for a view with a larger number than its own view-number"
    /// [VRR §4.2 step 1]. \[DESIGN\] It does not notice one `starter` sent
    /// while this backup still hears its primary, whose reads a lease
    /// confirms (`vr/lease.rs`, RULES.md D1417). Its own timer has it ask
    /// the others later (`vr/asking.rs`, D1620). It answers whether the
    /// message is of the view change it takes part in.
    fn notice(&mut self, view: u64, starter: ReplicaId, out: &mut Vec<Output>) -> bool {
        // \[DESIGN\] Behind its epoch, this replica's log does not reach the
        // mark the epoch began at. What it holds is the epoch before's,
        // which a view change of this epoch must not choose, so it takes
        // no part in one. A later view is learned, and the state asked of
        // its primary (`vr/transfer.rs`) [VRR §7].
        if self.behind_epoch() {
            if view > self.view {
                self.later_view(view, out);
            }
            return false;
        }
        if view > self.view {
            if self.follows(starter) {
                return false;
            }
            self.start_view_change(view, out);
        }
        view == self.view && self.status == Status::ViewChange && self.change.open
    }

    /// "When replica i receives STARTVIEWCHANGE messages for its view-number
    /// from f other replicas, it sends a ⟨DOVIEWCHANGE v, l, v′, n, k, i⟩
    /// message to the node that will be the primary in the new view" [VRR
    /// §4.2 step 2].
    pub(super) fn on_start_view_change(&mut self, m: StartViewChange, out: &mut Vec<Output>) {
        if self.notice(m.view, m.replica, out) {
            self.change.started.insert(m.replica);
            self.check_started(out);
        }
    }

    /// Sends the DOVIEWCHANGE once f others have started the view change,
    /// and again at each heartbeat until the view starts. "Here v is its
    /// view-number, l is its log, v′ is the view number of the latest view
    /// in which its status was normal, n is the op-number, and k is the
    /// commit-number." \[DESIGN\] f is [VRR §2.2]'s threshold, the group's
    /// size less a quorum, which in a group of even size is one less than
    /// a quorum's others (RULES.md D4183). The new primary still takes the
    /// view only from a quorum's DOVIEWCHANGEs, which is what keeps every
    /// committed record.
    fn check_started(&mut self, out: &mut Vec<Output>) {
        let threshold = self.members.len().saturating_sub(self.quorum());
        if self.change.started.len() < threshold {
            return;
        }
        self.change.done = true;
        let primary = self.primary_of(self.view);
        if primary == self.me {
            let mine = self.candidate();
            return self.take_candidate(self.me, mine, out);
        }
        let sent = self.change.sent.as_ref().filter(|(epoch, _)| *epoch == self.epoch).map(|(_, frame)| Record::clone(frame));
        let frame = match sent {
            Some(frame) => frame,
            None => self.encode_done(),
        };
        out.push(Output::Send { to: primary, frame });
    }

    /// This replica's DOVIEWCHANGE, encoded and kept to be sent again.
    fn encode_done(&mut self) -> Record {
        let Candidate { after, log, marks, normal_view, op, commit } = self.candidate();
        let done = DoViewChange { view: self.view, after, log, marks, normal_view, op, commit, replica: self.me };
        let frame = Record::from(Message::DoViewChange(done).encode(self.epoch));
        self.change.sent = Some((self.epoch, Record::clone(&frame)));
        frame
    }

    /// This replica's own log as a candidate for the view, its window
    /// shared, not copied (RULES.md D3301).
    fn candidate(&self) -> Candidate {
        let (after, log, marks) = (self.log.first(), self.log.after(self.log.first()), self.log.marks_after(self.log.first()));
        Candidate { after, log, marks, normal_view: self.normal_view, op: self.op(), commit: self.commit }
    }

    /// A DOVIEWCHANGE, to the primary of its view.
    pub(super) fn on_do_view_change(&mut self, m: DoViewChange, out: &mut Vec<Output>) {
        // The primary of the view already, made again from its journal,
        // waits for the next view, never completing its own again (RULES.md
        // D57), though a backup that missed STARTVIEW asks on.
        if self.normal_view == m.view && self.is_primary() {
            return;
        }
        if self.notice(m.view, m.replica, out) && self.is_primary() {
            let candidate =
                Candidate { after: m.after, log: m.log, marks: m.marks, normal_view: m.normal_view, op: m.op, commit: m.commit };
            self.take_candidate(m.replica, candidate, out);
        }
    }

    /// [VRR §4.2 step 3] reads "When the new primary receives f + 1
    /// DOVIEWCHANGE messages from different replicas (including itself), it
    /// sets its view-number to that in the messages and selects as the new
    /// log the one contained in the message with the largest v′; if several
    /// messages have the same v′ it selects the one among them with the
    /// largest n. It sets its op-number to that of the topmost entry in the
    /// new log, sets its commit-number to the largest such number it
    /// received in the DOVIEWCHANGE messages, changes its status to normal,
    /// and informs the other replicas of the completion of the view change
    /// by sending ⟨STARTVIEW v, l, n, k⟩ messages to the other replicas".
    fn take_candidate(&mut self, from: ReplicaId, candidate: Candidate, out: &mut Vec<Output>) {
        self.change.candidates.insert(from, candidate);
        // \[DESIGN\] Only a log of the largest v′ and n can be chosen, so
        // the others' logs are let go as they come, and the new primary
        // holds one other replica's window at most (RULES.md D3302).
        let best = self.change.candidates.values().map(|c| (c.normal_view, c.op)).max().unwrap_or_default();
        for held in self.change.candidates.values_mut().filter(|c| (c.normal_view, c.op) < best) {
            held.log = Vec::new();
            held.marks.clear();
        }
        if self.change.candidates.len() < self.quorum() || !self.change.candidates.contains_key(&self.me) {
            return;
        }
        let commit = self.change.candidates.values().map(|c| c.commit).max().unwrap_or(0);
        let chosen = self.change.candidates.values().max_by_key(|c| (c.normal_view, c.op)).cloned().unwrap_or_default();
        // \[DESIGN\] A primary whose log does not reach the chosen window,
        // or knows less committed than the window lets go, cannot take the
        // view. It gives it up to the next, whose primary may. It fetches a
        // state transfer itself later, as a backup.
        if !self.install(chosen.after, (chosen.log, chosen.marks), out) {
            return self.start_view_change(self.view.saturating_add(1), out);
        }
        self.enter_view(commit, out);
        self.lead.inherited = self.op();
        out.push(Output::Event(ReplicaEvent::ViewChanged { view: self.view, primary: self.me }));
        let (after, log) = (self.log.first(), self.log.after(self.log.first()));
        let marks = self.log.marks_after(after);
        let configuration = self.configuration.clone();
        let began = self.epoch_began;
        let start =
            Message::StartView(StartView { view: self.view, after, log, marks, op: self.op(), commit: self.commit, configuration, began });
        self.broadcast(&start, out);
        self.after_commit(out);
        self.try_commit(out);
    }

    /// [VRR §4.2 step 5] reads "When other replicas receive the STARTVIEW
    /// message, they replace their log with the one in the message, set
    /// their op-number to that of the latest entry in the log, set their
    /// view-number to the view number in the message, change their status
    /// to normal … If there are non-committed operations in the log, they
    /// send a ⟨PREPAREOK v, n, i⟩ message to the primary; here n is the
    /// op-number. Then they execute all operations known to be committed
    /// that they haven't executed previously, advance their commit-number".
    pub(super) fn on_start_view(&mut self, m: StartView, out: &mut Vec<Output>) {
        let current = m.view == self.view && self.status == Status::Normal;
        if m.view < self.view || current {
            return;
        }
        self.depose(out);
        self.view = m.view;
        // \[DESIGN\] A backup whose log does not reach the primary's window,
        // or knows less committed than it lets go, fetches a state transfer
        // first (`vr/transfer.rs`).
        if !self.install(m.after, (m.log, m.marks), out) {
            return self.fetch_state(out);
        }
        self.enter_view(m.commit, out);
        out.push(Output::Event(ReplicaEvent::ViewChanged { view: self.view, primary: self.primary_of(self.view) }));
        if self.op() > self.commit {
            self.acknowledge(out);
        }
        self.after_commit(out);
    }

    /// Replaces the log after `after` by `log`, the window of another
    /// replica. The journal's records after the two agree are removed, and
    /// the rest of `log` is written. A `PersistState` follows, so the
    /// journal changes at once. What `log` holds through this window's
    /// first position is skipped, because what was let go here was
    /// committed, and so is the same in every log.
    ///
    /// It answers false, with nothing changed, in three cases. This log
    /// may not reach `after`. Or `after` may be past what this replica knows
    /// committed. The records through `after` are then committed and let go
    /// by the window, while those held here between the commit-number and
    /// `after` may be another view's, which no log can tell, so only a
    /// state transfer brings this replica past them. Or `log` may disagree
    /// with a record known committed here.
    pub(super) fn install(&mut self, after: u64, (log, marks): (Vec<Record>, Marks), out: &mut Vec<Output>) -> bool {
        if self.op() < after || self.commit < after {
            return false;
        }
        let (after, log) = self.within_window(after, log);
        let agree = self.log.agreeing(after, &log);
        let kept = after.saturating_add(u64::try_from(agree).unwrap_or(u64::MAX));
        // A log disagreeing with a record held here and known committed
        // is no log to take, because committed records are the same in every
        // log.
        if kept < self.commit.min(self.op()) {
            return false;
        }
        if self.op() > kept {
            out.push(Output::Truncate { after: Lsn(kept) });
        }
        self.durable = self.durable.min(kept);
        self.log.truncate_to(kept);
        let mut at = kept;
        for record in log.into_iter().skip(agree) {
            at = at.saturating_add(1);
            self.log.push(record.clone());
            if let Some(mark) = marks.get(&at) {
                self.log.set_mark(at, mark.clone());
                out.push(Output::Mark { at: Lsn(at), mark: mark.clone() });
            }
            self.persist(at, record, out);
        }
        true
    }

    /// `log`, after `after`, from this window's first position on. If
    /// `after` is before it, the records through it are skipped.
    fn within_window(&self, after: u64, log: Vec<Record>) -> (u64, Vec<Record>) {
        let first = self.log.first();
        if after >= first {
            return (after, log);
        }
        let skip = usize::try_from(first.saturating_sub(after)).unwrap_or(usize::MAX);
        (first, log.into_iter().skip(skip).collect())
    }

    /// The replica becomes normal in its view, its view-number and v′ and
    /// log written at once, knowing `commit` committed.
    pub(super) fn enter_view(&mut self, commit: u64, out: &mut Vec<Output>) {
        self.normal_view = self.view;
        self.status = Status::Normal;
        self.persist_state(out);
        self.commit = self.commit.max(commit).min(self.op());
        self.lead = Lead { inherited: self.op(), began: self.timers.now, ..Lead::default() };
        self.change = Change::default();
        self.timers.heard = 0;
        self.asked = None;
        // The log is fetched from the primary of the view from now on,
        // not from a replica once fetched from, which may have left.
        self.source = None;
    }
}
