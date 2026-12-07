//! \[EXTENSION\] VR's normal operation [VRR §4.1]. The primary orders
//! records, backups prepare them in order, and the primary commits a record
//! once a quorum holds it durably. "Replicas participate in processing of
//! client requests only when their status is normal."

use std::cmp::Ordering;

use super::frame::{Commit, Message, Prepare, PrepareOk};
use super::{Status, Vr};
use crate::{Configuration, Lsn, Mark, Output, Record, ReplicaEvent, Role};

impl Vr {
    /// "The primary advances op-number, adds the request to the end of the
    /// log … Then it sends a ⟨PREPARE v, m, n, k⟩ message to the other
    /// replicas" [VRR §4.1 step 3]. The record is also written to the
    /// primary's journal, and it counts toward a quorum once durable.
    /// \[DESIGN\] None is taken while a hand-over is asked, as the operator
    /// asked, so none is told refused (RULES.md D1490).
    pub(super) fn append(&mut self, record: Record, out: &mut Vec<Output>) {
        if self.lead.handing.is_some() {
            return;
        }
        if !self.lead.serving || self.reconfiguring() {
            out.push(Output::Event(ReplicaEvent::AppendRefused));
            return;
        }
        self.append_marked(record, None, out);
    }

    /// Appends `record`, marked a reconfiguration to `configuration`,
    /// beginning the next epoch, if one is given (`vr/reconfigure.rs`). The
    /// PREPARE carries the mark.
    pub(super) fn append_marked(&mut self, record: Record, configuration: Option<Configuration>, out: &mut Vec<Output>) {
        self.log.push(record.clone());
        let op = self.op();
        out.push(Output::Assigned(Lsn(op)));
        let mark = configuration.map(|configuration| Mark { epoch: self.epoch.saturating_add(1), configuration });
        // \[DESIGN\] The mark is written before its record. A journal keeps
        // a prefix of its writes through a crash, and the record is
        // acknowledged once durable. So a mark written after it could be
        // lost with the record kept, and the record's reconfiguration
        // forgotten. A mark kept without its record is void.
        if let Some(mark) = &mark {
            self.log.set_mark(op, mark.clone());
            out.push(Output::Mark { at: Lsn(op), mark: mark.clone() });
        }
        self.persist(op, record.clone(), out);
        self.own.insert(op, record.clone());
        // \[DESIGN\] A primary fallen silent keeps the record and sends no
        // PREPARE, which a backup would hear as the primary it no longer
        // is. Its heartbeats send it again once a quorum answers (RULES.md
        // D4182).
        if !self.lapsed() {
            let prepare = Message::Prepare(Prepare { view: self.view, record, op, commit: self.commit, mark });
            self.broadcast(&prepare, out);
        }
    }

    /// [VRR §4.1 step 4] reads "Backups process PREPARE messages in order: a
    /// backup won't accept a prepare with op-number n until it has entries
    /// for all earlier requests in its log. When a backup i receives a
    /// PREPARE message, it waits until it has entries in its log for all
    /// earlier requests (doing state transfer if necessary to get the
    /// missing information). Then it increments its op-number, adds the
    /// request to the end of its log … and sends a ⟨PREPAREOK v, n, i⟩
    /// message to the primary". \[DESIGN\] As a departure, the PREPAREOK
    /// waits for the record to be durable (`persisted`). A PREPARE already held
    /// is answered again, as its PREPAREOK may have been lost.
    pub(super) fn on_prepare(&mut self, m: Prepare, out: &mut Vec<Output>) {
        if !self.in_view(m.view, out) {
            return;
        }
        let next = self.op().saturating_add(1);
        match m.op.cmp(&next) {
            Ordering::Greater => self.get_state(self.op(), out),
            Ordering::Equal => {
                self.log.push(m.record.clone());
                if let Some(mark) = m.mark {
                    self.log.set_mark(m.op, mark.clone());
                    out.push(Output::Mark { at: Lsn(m.op), mark });
                }
                self.persist(m.op, m.record, out);
            }
            Ordering::Less => self.acknowledge(out),
        }
        self.learn_commit(m.commit, out);
    }

    /// Whether a backup takes a PREPARE or COMMIT of `view` from its
    /// primary. "Replicas only process normal protocol messages
    /// containing a view-number that matches the view-number they know. If
    /// the sender is behind, the receiver drops the message. If the sender
    /// is ahead, the replica performs a state transfer" [VRR §4.1]. So too
    /// does a replica in a view change for `view` whose primary is already
    /// normal in it, as its STARTVIEW was lost.
    fn in_view(&mut self, view: u64, out: &mut Vec<Output>) -> bool {
        if view < self.view {
            return false;
        }
        let behind = view > self.view || self.status == Status::ViewChange;
        if behind {
            self.later_view(view, out);
            return false;
        }
        // Heard from the primary, normal or fetching its state.
        self.timers.heard = 0;
        let normal = self.status == Status::Normal;
        self.rejoin.heard(normal);
        normal
    }

    /// ⟨PREPAREOK v, n, i⟩ for every record durable, which "indicate[s]
    /// that this operation and all earlier ones have prepared locally"
    /// [VRR §4.1 step 4].
    pub(super) fn acknowledge(&self, out: &mut Vec<Output>) {
        self.acknowledge_beat(0, out);
    }

    /// `acknowledge`, echoing `beat`, the beat of the COMMIT it answers, 0
    /// if none (`vr/lease.rs`).
    fn acknowledge_beat(&self, beat: u64, out: &mut Vec<Output>) {
        if self.is_primary() {
            return;
        }
        let op = self.durable.min(self.op());
        let ok = Message::PrepareOk(PrepareOk { view: self.view, op, replica: self.me, beat });
        self.send(self.primary_of(self.view), &ok, out);
    }

    /// \[EXTENSION\] (RULES.md D1489) Of a primary in normal status, its
    /// op-number and each backup's highest PREPAREOK of the view, or the
    /// log it took over for one not heard from yet. A backup acknowledges
    /// what it holds durable, so its lag is the op-numbers between.
    pub(super) fn acknowledged(&self) -> Option<(Lsn, Vec<(crate::ReplicaId, Lsn)>)> {
        if self.status != Status::Normal || !self.is_primary() {
            return None;
        }
        let acked = |m: &crate::ReplicaId| Lsn(self.lead.acked.get(m).copied().unwrap_or(self.lead.inherited));
        Some((Lsn(self.op()), self.members.iter().filter(|&&m| m != self.me).map(|m| (*m, acked(m))).collect()))
    }

    /// "The primary waits for f PREPAREOK messages from different backups;
    /// at this point it considers the operation (and all earlier ones) to be
    /// committed" [VRR §4.1 step 5].
    pub(super) fn on_prepare_ok(&mut self, m: PrepareOk, out: &mut Vec<Output>) {
        if m.view != self.view || self.status != Status::Normal || !self.is_primary() {
            return;
        }
        let op = m.op.min(self.op());
        let acked = self.lead.acked.entry(m.replica).or_default();
        *acked = op.max(*acked);
        self.echoed(m.replica, m.beat);
        self.try_commit(out);
    }

    /// The highest op-number a quorum holds durably, counting this replica
    /// once its own copy is durable, committed.
    pub(super) fn try_commit(&mut self, out: &mut Vec<Output>) {
        let mut commit = self.commit;
        while commit < self.op() {
            let next = commit.saturating_add(1);
            let backups = self.lead.acked.values().filter(|&&acked| acked >= next).count();
            let holders = backups.saturating_add(usize::from(self.durable >= next));
            if holders < self.quorum() {
                break;
            }
            commit = next;
        }
        if commit > self.commit {
            self.commit = commit;
            self.after_commit(out);
        }
    }

    /// "When a backup learns of a commit, it waits until it has the request
    /// in its log (which may require state transfer) and until it has
    /// executed all earlier operations" [VRR §4.1 step 7]. A backup's log agrees
    /// with its primary's through its op-number in a view, so what is
    /// committed of it is known at once.
    pub(super) fn learn_commit(&mut self, commit: u64, out: &mut Vec<Output>) {
        if commit > self.op() {
            self.get_state(self.op(), out);
        }
        let known = commit.min(self.op());
        if known > self.commit {
            self.commit = known;
            self.after_commit(out);
        }
    }

    /// The primary's ⟨COMMIT v, k⟩ [VRR §4.1 step 6]. \[DESIGN\] A backup
    /// normal in the view answers each with a PREPAREOK echoing its beat,
    /// which confirms the primary's reads (RULES.md D1417). So it also
    /// acknowledges again the records it holds durably past the
    /// commit-number, which the primary of a new view, or one whose window
    /// the backup's acknowledgement is before, waits on (`heartbeat`).
    pub(super) fn on_commit(&mut self, m: Commit, out: &mut Vec<Output>) {
        if self.in_view(m.view, out) {
            self.learn_commit(m.number, out);
            if self.status == Status::Normal {
                self.acknowledge_beat(m.beat, out);
            }
        }
    }

    /// What follows a commit-number advanced. A serving primary's database
    /// is told, records in doubt are resolved, and the records delivered.
    pub(super) fn after_commit(&mut self, out: &mut Vec<Output>) {
        if self.lead.serving {
            out.push(Output::Committed(Lsn(self.commit)));
            let commit = self.commit;
            self.own.retain(|&at, _| at > commit);
        }
        while let Some(entry) = self.in_doubt.first_entry() {
            if *entry.key() > self.commit {
                break;
            }
            let (at, record) = entry.remove_entry();
            let kept = self.record(at) == Some(&record);
            out.push(Output::Outcome { at: Lsn(at), kept: Some(kept) });
        }
        self.deliver(out);
        self.check_epoch(out);
    }

    /// The records committed and durable here delivered to the database,
    /// but to a serving primary's, which wrote them, and to a new primary's
    /// only through the log it took over.
    pub(super) fn deliver(&mut self, out: &mut Vec<Output>) {
        // A database behind the window cannot be given the records it
        // lacks, so it takes a state transfer first (`opened`). One retired,
        // its replica leaving or removed, takes nothing more, even from a
        // state transfer installed after (RULES.md D3330, D3332).
        let retired = matches!(self.status, Status::Leaving | Status::Removed);
        if self.lead.serving || self.applied < self.log.first() || retired {
            return;
        }
        let mut through = self.commit.min(self.durable);
        if self.status == Status::Normal && self.is_primary() {
            through = through.min(self.lead.inherited);
        }
        if through > self.delivered {
            self.delivered = through;
            out.push(Output::Deliver { through: Lsn(through) });
        }
    }

    /// The journal made the record at `at` durable, one `Persisted` for
    /// each `Persist`, in order. One answering a write a `PersistState` has
    /// made durable since tells nothing. A backup acknowledges, and a
    /// primary counts its own copy.
    pub(super) fn persisted(&mut self, at: u64, out: &mut Vec<Output>) {
        self.writes.taken = self.writes.taken.saturating_add(1);
        let stale = self.writes.taken <= self.writes.synced;
        if stale || at != self.durable.saturating_add(1) || at > self.op() {
            return;
        }
        self.durable = at;
        if self.status != Status::Normal {
            return self.deliver(out);
        }
        if self.is_primary() {
            self.try_commit(out);
        } else {
            self.acknowledge(out);
            self.deliver(out);
        }
    }

    /// The timer. A primary sends its heartbeat, unless no quorum answered
    /// it for two view timeouts (`vr/lease.rs`, RULES.md D4182). A backup
    /// counts how long it has not heard from its primary, and a replica how
    /// long its view
    /// change or state transfer has lasted. Past the timeout, it asks the
    /// others to change to the next view, and starts the change once a
    /// quorum is willing (`vr/asking.rs`, RULES.md D1620). "A view change
    /// may not succeed, e.g., because the new primary fails. In this case
    /// the replicas will start a further view change" [VRR §4.2].
    /// Meanwhile, at each heartbeat, it sends again what it is waiting on
    /// an answer to. A replica recovering sends its RECOVERY, and nothing
    /// else. \[DESIGN\] A tick not `counted`, one its driver took late, is
    /// no silence (RULES.md D1624). A replica that did not run counts the
    /// ticks it missed as one, as it could hear nothing meanwhile.
    pub(super) fn tick(&mut self, counted: bool, out: &mut Vec<Output>) {
        self.timers.now = self.timers.now.saturating_add(1);
        self.timers.beat = self.timers.beat.saturating_add(1);
        let beat = self.timers.beat >= self.options.heartbeat_ticks;
        if beat {
            self.timers.beat = 0;
            self.asked = None;
        }
        if self.status == Status::Recovering {
            if beat {
                self.send_recovery(out);
            }
            return;
        }
        if matches!(self.status, Status::Leaving | Status::Removed) {
            if beat && self.status == Status::Leaving {
                self.ask_started(out);
            }
            return;
        }
        let leading = self.status == Status::Normal && self.is_primary();
        if leading {
            self.count_unanswered(counted);
            if beat && !self.lapsed() {
                self.heartbeat(out);
            }
            return;
        }
        self.timers.heard = self.timers.heard.saturating_add(u64::from(counted));
        if self.timers.heard >= self.options.view_timeout_ticks {
            // \[DESIGN\] A replica behind its epoch, its log not reaching the
            // mark the epoch began at, starts no view change, nor takes
            // part in one (`vr/view_change.rs`, `notice`). It asks every
            // other member for the state, as any normal in the view answers
            // [VRR §5.2], and learns a later view from them.
            if self.behind_epoch() {
                self.timers.heard = 0;
                self.asked = None;
                self.source = None;
                return self.get_state_from_all(self.commit, out);
            }
            return self.ask_change(beat, out);
        }
        if beat {
            self.send_again(out);
        }
    }

    /// What a replica waiting on others sends again at a heartbeat.
    fn send_again(&mut self, out: &mut Vec<Output>) {
        match self.status {
            Status::Normal | Status::Recovering | Status::Leaving | Status::Removed => {}
            Status::ViewChange => {
                if self.change.open {
                    self.send_view_change(out);
                }
            }
            Status::Transfer => self.get_state(self.commit, out),
        }
    }

    /// To each backup, the records past the last it acknowledged, then
    /// ⟨COMMIT v, k⟩ [VRR §4.1 step 6] with its beat, which the backup
    /// echoes (`vr/lease.rs`).
    fn heartbeat(&self, out: &mut Vec<Output>) {
        let commit = Message::Commit(Commit { view: self.view, number: self.commit, beat: self.beat_now() });
        for backup in self.others() {
            // A backup heard nothing from holds the log the view began
            // with, as STARTVIEW gave it. The records after are sent
            // again, as a PREPARE lost is never sent otherwise.
            let acked = self.lead.acked.get(&backup).copied().unwrap_or(self.lead.inherited);
            // Behind what is retained, a backup learns the commit-number and
            // asks for the state (`vr/transfer.rs`).
            if acked < self.op() && acked >= self.log.first() {
                self.resend(backup, acked, out);
            }
            self.send(backup, &commit, out);
        }
    }

    /// The records past `acked` sent again to `backup`, as many as the
    /// options say.
    fn resend(&self, backup: crate::ReplicaId, acked: u64, out: &mut Vec<Output>) {
        let last = acked.saturating_add(self.options.resend_records).min(self.op());
        for op in acked.saturating_add(1)..=last {
            if let Some(record) = self.record(op) {
                let mark = self.log.mark(op).cloned();
                let prepare = Prepare { view: self.view, record: record.clone(), op, commit: self.commit, mark };
                self.send(backup, &Message::Prepare(prepare), out);
            }
        }
    }

    /// The primary of a view begins to serve, its database to append, once
    /// the log it took over is committed and delivered. It does not serve
    /// again in an epoch it reconfigured out of (`vr/reconfigure.rs`).
    pub(super) fn serve(&mut self, out: &mut Vec<Output>) {
        let inherited = self.lead.inherited;
        let ready = self.commit >= inherited && self.applied >= inherited && !self.reopening;
        if self.status == Status::Normal && self.is_primary() && !self.lead.serving && ready && !self.reconfiguring() {
            self.lead.serving = true;
            // \[DESIGN\] No read confirmed until a quorum echoes a beat of
            // this view, whatever a driver was told before (RULES.md D1417).
            self.leased = 0;
            out.push(Output::Lease { ticks: 0 });
            out.push(Output::Role(Role::Primary { view: self.view }));
        }
    }

    /// A serving primary leaves its service. Its records not committed are
    /// in doubt, and its database, deposed, opens again from its files. Its
    /// driver then tells where it holds the log (`opened`).
    pub(super) fn depose(&mut self, out: &mut Vec<Output>) {
        if self.lead.serving {
            self.lead.serving = false;
            // Not served again until the database, opened again, tells
            // where it holds the log, as what it held before is forgotten.
            self.reopening = true;
            out.push(Output::Role(Role::Backup));
            self.in_doubt.append(&mut self.own);
        }
    }

    /// \[EXTENSION\] Its database, opened from its files, holds the log
    /// through `at`, every record of it committed (RULES.md D57, D1413).
    /// Delivery resumes after it, of what is committed and durable here.
    /// [VRR §5.1] has a recovering replica's application state tell the log
    /// prefix "captured on disk", "so that we obtain all the requests after
    /// that point, and so that we avoid rerunning operations that ran
    /// before the node failed". With its journal intact, it tells only
    /// itself. The view it is in is reported for the operator, who learns
    /// of a view entered by a change as it happens, and here of the first
    /// or the one a restart resumes.
    pub(super) fn opened(&mut self, at: u64, out: &mut Vec<Output>) {
        self.delivered = at;
        self.applied = at;
        self.rejoining(out);
        let deposed = std::mem::take(&mut self.reopening);
        if self.status == Status::Recovering {
            return self.begin_recovery(out);
        }
        if at > self.op() {
            // \[DESIGN\] The database holds more than the log, from a state
            // transfer it took whose journal writes a crash lost. What
            // it holds is committed, so the log is let go through it, and
            // the log after it fetched (RULES.md D57).
            self.log.retain_after(at);
            out.push(Output::Retain { through: Lsn(at) });
            self.commit = at;
            self.durable = at;
            self.unwritten = true;
            if self.status == Status::Normal {
                self.status = Status::Transfer;
                self.source = None;
            }
        }
        // What the database holds is committed. It is known so here, as the
        // journal tells only what was let go.
        self.commit = self.commit.max(at.min(self.op()));
        if self.unwritten {
            self.persist_state(out);
        }
        out.push(Output::Epoch { epoch: self.epoch, configuration: self.configuration.clone() });
        if matches!(self.status, Status::Leaving | Status::Removed) {
            // Leaving or removed before, as its state says, so its
            // database, opened again as it starts again, is retired again,
            // and it is told so (RULES.md D3330). One deposed as it began
            // leaving was told so then, its retirement after the deposition.
            // Leaving, it goes on asking the members.
            if !deposed {
                super::reconfigure::leave(out);
            }
            return;
        }
        out.push(Output::Event(ReplicaEvent::ViewChanged { view: self.view, primary: self.primary_of(self.view) }));
        if at < self.log.first() {
            // \[DESIGN\] The database holds less than the window begins at.
            // The journal was retained past it, by a state transfer whose
            // import a crash lost, or a checkpoint whose files it lost, so
            // the records between are gone from here. It fetches the state
            // of the primary of its view, or of another member if that is
            // this replica, before it takes part (RULES.md D57).
            let primary = self.primary_of(self.view);
            let from = if primary == self.me { self.others().into_iter().next() } else { Some(primary) };
            if let Some(from) = from {
                return self.fetch_state_from(from, out);
            }
        }
        if self.status == Status::Transfer {
            self.get_state(self.commit, out);
        }
        self.deliver(out);
        if self.status == Status::ViewChange && self.is_primary() && self.normal_view == self.view {
            // The primary of its view, made again from its journal, waits
            // for the next view. It starts that at once, never completing
            // its own again (RULES.md D57).
            self.start_view_change(self.view.saturating_add(1), out);
        }
    }
}
