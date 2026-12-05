//! \[EXTENSION\] VR's state transfer of the log [VRR §5.2]. "State transfer
//! is used by a node that has gotten behind (but hasn't crashed) to bring
//! itself up-to-date. There are two cases, depending on whether the slow
//! node has learned that it is missing requests in its current view, or has
//! heard about a later view." A log is a window (RULES.md D57, log
//! retention). A replica behind what another retains is answered NEEDSTATE,
//! and has its driver fetch a state transfer of its database
//! (`Output::FetchState`). It is told by `Input::Installed` where it then
//! holds the log, and the log after that is fetched as before.

use super::frame::{GetState, Message, NeedState, NewState};
use super::{Change, Lead, Status, Vr};
use crate::{Lsn, Output, Record, ReplicaEvent, ReplicaId};

impl Vr {
    /// "To get the state the replica sends a ⟨GETSTATE v, n′, i⟩ message to
    /// one of the other replicas, where v is its view-number and n′ is its
    /// op-number" [VRR §5.2]. Here it goes to the primary of v, which has
    /// every record of the view, or to the replica fetched from (`source`).
    /// It is asked once until answered or a heartbeat passes.
    pub(super) fn get_state(&mut self, op: u64, out: &mut Vec<Output>) {
        if self.asked == Some(op) {
            return;
        }
        self.asked = Some(op);
        let get = Message::GetState(GetState { view: self.view, op, replica: self.me });
        let to = self.source.unwrap_or_else(|| self.primary_of(self.view));
        if to == self.me {
            // The primary of its view, deposed by a message of a later
            // epoch from a replica it cannot reach, asks every other member.
            // Those in the later epoch, or leaving it, answer.
            for other in self.others() {
                self.send(other, &get, out);
            }
        } else {
            self.send(to, &get, out);
        }
    }

    /// [VRR §5.2] says of a replica that "has heard about a later view" that
    /// "In the latter it needs to learn about requests after the latest
    /// committed request in its log, since requests after that might have
    /// been reordered in the view change, so in this case it sets its
    /// op-number to its commit-number and removes all entries after this
    /// from its log." \[DESIGN\] As a departure, it keeps those entries until
    /// the NEWSTATE replaces them, at once with its view (`PersistState`).
    /// So a crash meanwhile leaves its journal as it was, never shortened
    /// with its view unchanged. It takes part in no view meanwhile.
    pub(super) fn later_view(&mut self, view: u64, out: &mut Vec<Output>) {
        self.depose(out);
        self.view = view;
        self.status = Status::Transfer;
        self.lead = Lead::default();
        self.change = Change::default();
        self.timers.heard = 0;
        self.asked = None;
        self.source = None;
        self.get_state(self.commit, out);
    }

    /// [VRR §5.2] reads "A replica responds to a GETSTATE message only if its
    /// status is normal and it is currently in view v. In this case it
    /// sends a ⟨NEWSTATE v, l, n, k⟩ message, where v is its view-number, l
    /// is its log after n′, n is its op-number, and k is its
    /// commit-number." \[EXTENSION\] One leaving answers too, and an asker
    /// of an earlier epoch is answered whatever its view, by one in a view
    /// change too, the NEWSTATE carrying the epoch's configuration
    /// (`vr/reconfigure.rs`).
    pub(super) fn on_get_state(&mut self, m: GetState, epoch: u64, out: &mut Vec<Output>) {
        // An asker behind the epoch, or behind the mark the epoch began
        // at, needs the log through the mark, committed, the same in every
        // view. So one in a view change answers it too, its log whole from
        // its last normal view, as the view change may wait on the asker.
        let behind = epoch < self.epoch || m.op < self.epoch_began;
        let answering = matches!(self.status, Status::Normal | Status::Leaving) || (self.status == Status::ViewChange && behind);
        // One behind its epoch, its commit-number before the mark the
        // epoch began at, has no log of the epoch to give.
        if (m.view != self.view && !behind) || !answering || m.op > self.op() || self.behind_epoch() {
            return;
        }
        // \[DESIGN\] An asker behind what is retained here must have its
        // database take this one's state first (RULES.md D57).
        if m.op < self.log.first() {
            let (configuration, highest) = (self.configuration.clone(), self.highest);
            let need = NeedState { view: self.view, op: m.op, configuration, highest, began: self.epoch_began };
            return self.send(m.replica, &Message::NeedState(need), out);
        }
        let (log, marks) = (self.log.after(m.op), self.log.marks_after(m.op));
        let configuration = self.configuration.clone();
        let new = Message::NewState(NewState {
            view: self.view,
            after: m.op,
            log,
            marks,
            op: self.op(),
            commit: self.commit,
            configuration,
            highest: self.highest,
            began: self.epoch_began,
        });
        self.send(m.replica, &new, out);
    }

    /// \[EXTENSION\] A NEEDSTATE answering the GETSTATE still waited on. The
    /// driver is to fetch a state transfer from its sender. One answering
    /// an older GETSTATE, or one a heartbeat has passed since, tells
    /// nothing, as this replica may have moved on, and asks again if it
    /// must. So the transfer fetched is always past this log, which cannot
    /// begin again before where it does.
    pub(super) fn on_need_state(&mut self, from: ReplicaId, m: &NeedState, out: &mut Vec<Output>) {
        if m.view != self.view || self.status == Status::ViewChange || self.asked != Some(m.op) {
            return;
        }
        self.fetch_state_from(from, out);
    }

    /// ⟨GETSTATE v, n′, i⟩ to every other member, for `op`, as the primary
    /// of the view may be gone. Any normal in the view answers.
    pub(super) fn get_state_from_all(&mut self, op: u64, out: &mut Vec<Output>) {
        self.asked = Some(op);
        let get = Message::GetState(GetState { view: self.view, op, replica: self.me });
        for other in self.others() {
            self.send(other, &get, out);
        }
    }

    /// \[EXTENSION\] Has the driver fetch a state transfer from the primary
    /// of the view (RULES.md D57). This replica takes part in nothing until
    /// it is installed, and its log is then fetched after it.
    pub(super) fn fetch_state(&mut self, out: &mut Vec<Output>) {
        self.fetch_state_from(self.primary_of(self.view), out);
    }

    /// \[EXTENSION\] Has the driver fetch a state transfer from `from`,
    /// which the log after it is fetched from too.
    pub(super) fn fetch_state_from(&mut self, from: ReplicaId, out: &mut Vec<Output>) {
        self.depose(out);
        self.status = Status::Transfer;
        self.lead = Lead::default();
        self.change = Change::default();
        self.timers.heard = 0;
        self.asked = None;
        self.source = Some(from);
        out.push(Output::FetchState { from });
    }

    /// \[EXTENSION\] `Input::Installed`. The database took a state transfer
    /// whose database holds the log through `at`, so it holds the log
    /// through it in place of what it held. It holds the exporter's
    /// `records` after it, all committed, which the database is given
    /// again, and the journal follows. A record in doubt through `at` has
    /// an outcome no log can tell.
    ///
    /// Fetching still, the log after the records is fetched next.
    /// Recovering, the recovery goes on from what is held now
    /// (`vr/recovery.rs`). Moved on meanwhile, to a view change or a view,
    /// the log after them is kept, as it may be acknowledged. A primary of
    /// its view not yet serving, which took the state its database lacked,
    /// then has its database given the log it took over, and serves.
    ///
    /// \[DESIGN\] No record of the log is let go or cut by an install
    /// but one that differs from the exporter's records, which are
    /// committed, so it never was (RULES.md D3801). The records through
    /// `at` stay until a checkpoint's retention lets them go, so a crash
    /// before the database took the state leaves it every record its own
    /// files need, but where the state reaches past the log's end, as a
    /// replica new or far behind takes one. Its log then begins after it,
    /// and a crash before the database took the state has it made anew
    /// and fetch again (RULES.md D3622). The driver gives the database
    /// the records before this log's window itself, and tells the state
    /// from where the window begins (RULES.md D3802). A state behind the
    /// window all the same, of a database whose export carries no records,
    /// leaves the log as it is, and the state is fetched again.
    pub(super) fn installed(&mut self, at: u64, records: Vec<Record>, out: &mut Vec<Output>) {
        let fetching = self.status == Status::Transfer;
        self.delivered = at;
        self.applied = at;
        if at < self.log.first() {
            return self.fetch_behind_window(out);
        }
        if at >= self.op() {
            // The state reaches past this log's end, so every record held
            // is one the database now holds or one superseded, and the log
            // begins after it.
            self.log.retain_after(at);
            out.push(Output::Retain { through: Lsn(at) });
        }
        let agree = self.log.agreeing(at, &records);
        let kept = at.saturating_add(u64::try_from(agree).unwrap_or(u64::MAX));
        if records.len() > agree && self.op() > kept {
            out.push(Output::Truncate { after: Lsn(kept) });
            self.log.truncate_to(kept);
            self.durable = self.durable.min(kept);
        }
        let mut through = kept;
        for record in records.into_iter().skip(agree) {
            through = through.saturating_add(1);
            if through > self.op() {
                self.log.push(record.clone());
                self.persist(through, record, out);
            }
        }
        // A record in doubt at a position the state holds has an outcome
        // no log can tell now.
        while let Some(entry) = self.in_doubt.first_entry() {
            if *entry.key() > at {
                break;
            }
            out.push(Output::Outcome { at: Lsn(entry.remove_entry().0), kept: None });
        }
        // What the exporter's records reach is committed.
        self.commit = self.commit.max(through).min(self.op());
        if self.status == Status::Recovering {
            // Recovering, with the state fetched first, it recovers again, by
            // a RECOVERY of a new nonce, from where the database holds now.
            // No state is written, as a journal holding records and no state
            // is one to recover from (`vr/recovery.rs`).
            return self.recover_again(out);
        }
        self.persist_state(out);
        if fetching {
            self.asked = None;
            self.get_state(through, out);
        } else {
            self.deliver(out);
        }
    }

    /// \[DESIGN\] The database took a state behind this log's window, so
    /// the records between are in neither (RULES.md D3801). The log is
    /// kept whole, and the state is fetched again, of the member it came
    /// from, or as `opened` fetches it, by then of a later checkpoint.
    fn fetch_behind_window(&mut self, out: &mut Vec<Output>) {
        if matches!(self.status, Status::Recovering | Status::Leaving | Status::Removed) {
            return;
        }
        let primary = self.primary_of(self.view);
        let from = self
            .source
            .filter(|&source| source != self.me)
            .or_else(|| if primary == self.me { self.others().into_iter().next() } else { Some(primary) });
        if let Some(from) = from {
            self.fetch_state_from(from, out);
        }
    }

    /// "When replica i receives the NEWSTATE message, it appends the log in
    /// the message to its log and updates its state using the other
    /// information in the message" [VRR §5.2]. A backup of the view skips
    /// the records it holds, because in one view they are the same.
    pub(super) fn on_new_state(&mut self, m: NewState, out: &mut Vec<Output>) {
        if m.view < self.view && !(self.status == Status::Transfer && self.behind_epoch()) {
            return;
        }
        match self.status {
            Status::Normal => {
                if m.view == self.view {
                    self.append_state(m, out);
                }
            }
            Status::Transfer => {
                if m.view >= self.view {
                    // \[DESIGN\] Fetching, a replica takes the log of a later
                    // view too. The view moved on as it fetched, and the log
                    // after its commit-number is the later view's all the same.
                    self.view = m.view;
                    self.take_state(m, out);
                } else if self.behind_epoch() {
                    self.take_earlier_state(m, out);
                }
            }
            Status::ViewChange | Status::Recovering | Status::Leaving | Status::Removed => {}
        }
    }

    /// Takes the state `m` of an earlier view, behind the mark this
    /// replica's epoch began at, through the mark, committed. Then it takes
    /// part in the view change the group is in, which waits on it.
    fn take_earlier_state(&mut self, m: NewState, out: &mut Vec<Output>) {
        if m.after <= self.commit && self.install(m.after, (m.log, m.marks), out) {
            self.asked = None;
            let known = m.commit.min(self.op());
            self.commit = self.commit.max(known);
            self.after_commit(out);
        }
    }

    /// A NEWSTATE to a backup of the view. The records past its log are
    /// appended, with the marks among them.
    fn append_state(&mut self, m: NewState, out: &mut Vec<Output>) {
        if self.is_primary() || m.after > self.op() {
            return;
        }
        self.asked = None;
        let mut at = m.after;
        for record in m.log {
            at = at.saturating_add(1);
            if at > self.op() {
                self.log.push(record.clone());
                if let Some(mark) = m.marks.get(&at) {
                    self.log.set_mark(at, mark.clone());
                    out.push(Output::Mark { at: Lsn(at), mark: mark.clone() });
                }
                self.persist(at, record, out);
            }
        }
        self.learn_commit(m.commit, out);
    }

    /// A NEWSTATE to a replica fetching a later view's log. Its log after
    /// `after` is replaced, `after` being within what it knows committed,
    /// so it holds the log of the replica that answered. Then it is normal
    /// in the view, as STARTVIEW would have made it.
    fn take_state(&mut self, m: NewState, out: &mut Vec<Output>) {
        if m.after > self.commit {
            return;
        }
        if !self.install(m.after, (m.log, m.marks), out) {
            return self.fetch_state(out);
        }
        self.enter_view(m.commit, out);
        out.push(Output::Event(ReplicaEvent::ViewChanged { view: self.view, primary: self.primary_of(self.view) }));
        self.acknowledge(out);
        self.after_commit(out);
    }
}
