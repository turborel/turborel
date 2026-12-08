//! \[EXTENSION\] VR's recovery of a replica whose journal holds no state
//! [VRR §4.3] (RULES.md D57). The state was lost, or never written, as
//! for a member that has not run. It cannot take part in a view or a view
//! change until it has a state at least as recent as it had. It sends
//! RECOVERY with a nonce to every other member, and waits for
//! RECOVERYRESPONSE from f + 1 of them, each echoing the nonce. One of them
//! is from the primary of the latest view they name, whose log it takes.
//! Then it is normal in that view. A member answers only while normal, and
//! as primary with its log.
//!
//! \[DESIGN\] These are the departures.
//! * The log taken is a window (log retention). A database holding the
//!   log past the window's first position takes the window and follows
//!   from where it holds, the journal written to hold the window. One
//!   behind the window fetches a state transfer of the primary's database
//!   first (`vr/transfer.rs`), recovering still. So it takes part in no
//!   view change with a log it has not got, and recovers again, from the
//!   primary's log, once the state is installed.
//! * A new group's replicas are made normal in view 0 ([`Vr::new`]), not
//!   recovering. A replica with no journal and a database holding nothing
//!   recovers like any other, waiting for a primary to answer. It may be a
//!   new member joined by a reconfiguration, or a member whose journal and
//!   database were both lost, of a group that holds a log elsewhere [VRR
//!   §7]. Members as empty as it could not tell that from a new group. A
//!   group of one recovers at once, from its database alone.
//! * One in a view change answers too, with the view it was last normal in
//!   and, as its primary, its log. So the view change, which waits on the
//!   members recovering, goes on.
//! * A replica whose journal holds records but no state is treated as
//!   having lost it. The state is written first, as the replica is opened
//!   (`vr/normal.rs`, `opened`).
//! * \[DESIGN\] A member taken out of its group, stopped, starts again
//!   as a new group of one from what its journal holds ([`Vr::taken_out`],
//!   RULES.md D2914). It needs no other member, as one recovering alone
//!   does.

use std::collections::BTreeMap;

use turborel::error::Result;

use super::frame::{Message, PrimaryLog, Recovery, RecoveryResponse, ViewState};
use super::window::Window;
use super::{Change, Lead, Status, Vr};
use crate::{Lsn, Member, Output, Recovered, ReplicaEvent, ReplicaId, misuse};

impl Vr {
    /// \[DESIGN\] What `recovered`, the journal of member `me` stopped,
    /// holds, made the start of a new group of `me` alone (RULES.md D2914,
    /// D2915, D2916). Its state enters the epoch after its own, of `me`
    /// alone, beginning at the last record held. Every record held is then
    /// committed, as the group's one member has them all durably, and the
    /// database delivered them as it starts. The view is 0, which the
    /// replica, its primary, leaves for the next by a view change of one
    /// as it opens (`restart`). The highest number the group gave is kept,
    /// so a member added later takes a number no old member had. A state
    /// that names `me` alone already is kept, so asking twice enters one
    /// epoch. It gives the epoch entered, if one was.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the journal holds no state, as a member that never
    /// joined has none, and -916 if the state is malformed.
    pub fn taken_out(recovered: &mut Recovered, me: &Member) -> Result<Option<u64>> {
        let bytes = recovered.state.as_deref().ok_or_else(|| misuse("the member's journal holds no state of a group to take it out of"))?;
        let state = ViewState::decode(bytes)?;
        if state.configuration.iter().map(|m| m.id).eq([me.id]) {
            return Ok(None);
        }
        let held = u64::try_from(recovered.records.len()).unwrap_or(u64::MAX);
        let op = recovered.first.0.saturating_add(held);
        let epoch = state.epoch.saturating_add(1);
        let taken = ViewState {
            epoch,
            began: op,
            configuration: vec![me.clone()],
            highest: state.highest.max(me.id.0),
            view: 0,
            normal_view: 0,
            commit: op,
            removed: false,
        };
        recovered.state = Some(taken.encode());
        Ok(Some(epoch))
    }
}

/// What a replica recovering keeps.
#[derive(Debug, Default)]
pub(super) struct Recovering {
    /// The nonce its RECOVERY carries, which the responses echo.
    pub(super) nonce: u64,
    /// The responses, by replica.
    responses: BTreeMap<ReplicaId, RecoveryResponse>,
}

impl Vr {
    /// `Input::Opened` of a replica recovering. Its RECOVERY is sent, and a
    /// group of one recovers at once.
    pub(super) fn begin_recovery(&mut self, out: &mut Vec<Output>) {
        out.push(Output::Event(ReplicaEvent::Recovering));
        if self.members.len() == 1 {
            return self.recover_alone(out);
        }
        self.send_recovery(out);
    }

    /// Recovers again, the state fetched. The responses before are
    /// forgotten, and a RECOVERY of a new nonce is sent, whose responses the
    /// recovery takes.
    pub(super) fn recover_again(&mut self, out: &mut Vec<Output>) {
        self.recovering.responses.clear();
        self.recovering.nonce = self.recovering.nonce.wrapping_add(1);
        self.send_recovery(out);
    }

    /// ⟨RECOVERY i, x⟩ to every other member.
    pub(super) fn send_recovery(&self, out: &mut Vec<Output>) {
        let recovery = Message::Recovery(Recovery { replica: self.me, nonce: self.recovering.nonce });
        self.broadcast(&recovery, out);
    }

    /// A RECOVERY from `m.replica`. While normal, it is answered, as
    /// primary with the log. While in a view change, it is answered with
    /// the view this replica was last normal in, and its log if it was that
    /// view's primary, which it holds whole until the new view is
    /// installed. So members recovering take part in the view change, which
    /// waits on them. While leaving, it is answered with the epoch and its
    /// members, which a member recovering from behind the epoch adopts. It
    /// is answered in no other status.
    pub(super) fn on_recovery(&mut self, m: Recovery, out: &mut Vec<Output>) {
        if !matches!(self.status, Status::Normal | Status::ViewChange | Status::Leaving) {
            return;
        }
        let view = self.normal_view;
        let log = (self.primary_of(view) == self.me).then(|| self.primary_log());
        let response = RecoveryResponse {
            view,
            nonce: m.nonce,
            replica: self.me,
            configuration: self.configuration.clone(),
            highest: self.highest,
            began: self.epoch_began,
            log,
        };
        self.send(m.replica, &Message::RecoveryResponse(response), out);
        self.answered_recovery(m.replica);
    }

    /// This primary's log, as a window, for a replica recovering.
    fn primary_log(&self) -> PrimaryLog {
        let after = self.log.first();
        PrimaryLog { after, log: self.log.after(after), marks: self.log.marks_after(after), op: self.op(), commit: self.commit }
    }

    /// A RECOVERYRESPONSE, sent in `epoch`, kept if it echoes the nonce of
    /// this recovery. One of a later epoch than this replica knows has it
    /// adopt the epoch and its configuration, the responses of earlier
    /// epochs let go. The highest member number the group gave is learned
    /// from each (RULES.md D1421).
    pub(super) fn on_recovery_response(&mut self, m: RecoveryResponse, epoch: u64, out: &mut Vec<Output>) {
        if self.status != Status::Recovering || m.nonce != self.recovering.nonce || epoch < self.epoch {
            return;
        }
        self.highest = self.highest.max(m.highest);
        if epoch > self.epoch {
            self.epoch = epoch;
            self.epoch_began = m.began;
            self.members = super::reconfigure::members_of(&m.configuration);
            self.configuration.clone_from(&m.configuration);
            self.recovering.responses.clear();
            out.push(Output::Epoch { epoch, configuration: m.configuration.clone() });
            out.push(Output::Event(ReplicaEvent::Reconfigured { epoch, configuration: m.configuration.clone() }));
            if !self.members.contains(&self.me) {
                // No member of the epoch, it is leaving it, with nothing to
                // recover, until the members are normal in it, told so at
                // once (RULES.md D3330).
                self.status = Status::Leaving;
                self.persist_state(out);
                super::reconfigure::leave(out);
                return;
            }
        }
        // Only a member's answer counts. An answerer outside the group,
        // which this replica's setting may name, is no part of its quorums,
        // and tells only the epoch.
        if !self.members.contains(&m.replica) {
            return;
        }
        self.recovering.responses.insert(m.replica, m);
        self.check_recovered(out);
    }

    /// Whether the responses complete the recovery. They must be f + 1, the
    /// primary of the latest view's among them, of that view, with its log.
    /// An earlier answer of the same replica, of an earlier view it was
    /// primary of, is no log of the latest view. The primary answers again
    /// at this replica's next RECOVERY.
    fn check_recovered(&mut self, out: &mut Vec<Output>) {
        let f = self.members.len().saturating_sub(self.quorum());
        let responses = &self.recovering.responses;
        let latest = responses.values().map(|r| r.view).max().unwrap_or(0);
        let primary = self.primary_of(latest);
        if responses.len() > f
            && let Some(log) = responses.get(&primary).filter(|r| r.view == latest).and_then(|r| r.log.clone())
        {
            self.recover_from(latest, log, out);
        }
    }

    /// Recovers from the primary of `view`'s log, as the module's
    /// documentation says. \[DESIGN\] A log that holds otherwise a record
    /// this replica's database holds committed is another group's history,
    /// and the replica is refused (`foreign`, RULES.md D1493). So is a log
    /// ending before what the database holds. The database holds only
    /// records committed, and the primary of the latest view holds every
    /// record committed [VRR §4.2], so records past its log's end are of no
    /// history of this group's.
    fn recover_from(&mut self, view: u64, taken: PrimaryLog, out: &mut Vec<Output>) {
        let held = self.applied;
        if let Some(at) = self.disagreeing(&taken) {
            return self.foreign(at, out);
        }
        if held > taken.op {
            return self.foreign(taken.op.saturating_add(1), out);
        }
        self.view = view;
        self.lead = Lead::default();
        self.change = Change::default();
        self.timers.heard = 0;
        self.asked = None;
        // \[DESIGN\] Where its own log holds the last record its database
        // holds and the primary's no longer does, the two cannot be
        // compared. It takes the state then, as one behind does (RULES.md
        // D1493).
        let unchecked = held == taken.after && self.record(held).is_some();
        if held < taken.after || unchecked {
            // Recovering still, it takes part in nothing. It recovers again,
            // from the primary's log, once the state is installed.
            self.fetch_state(out);
            self.status = Status::Recovering;
            return;
        }
        // The log is taken from where this replica's window begins at
        // the earliest. The records before it were let go, which its
        // journal cannot take back, and its database holds them.
        let first = self.log.first();
        let begin = taken.after.max(first);
        if self.op() > begin {
            out.push(Output::Truncate { after: Lsn(begin) });
        }
        if begin > first {
            out.push(Output::Retain { through: Lsn(begin) });
        }
        self.log = Window::new(begin, Vec::new(), BTreeMap::new());
        let skip = usize::try_from(begin.saturating_sub(taken.after)).unwrap_or(usize::MAX);
        for (index, record) in taken.log.into_iter().enumerate().skip(skip) {
            let at = taken.after.saturating_add(u64::try_from(index).unwrap_or(u64::MAX)).saturating_add(1);
            self.log.push(record.clone());
            if let Some(mark) = taken.marks.get(&at) {
                self.log.set_mark(at, mark.clone());
                out.push(Output::Mark { at: Lsn(at), mark: mark.clone() });
            }
            self.persist(at, record, out);
        }
        self.epoch_began = self.epoch_began.max(taken.after.min(self.commit));
        self.commit = taken.commit.max(held).min(self.op());
        self.recovered(out);
        out.push(Output::Event(ReplicaEvent::Recovered { view, from: self.primary_of(view) }));
        self.acknowledge(out);
        self.after_commit(out);
    }

    /// \[DESIGN\] The first position at which this replica's log and
    /// `taken` hold different records, among those both hold through where
    /// its database holds the log (RULES.md D1493). Those are committed
    /// here, as the database holds only records committed, and a committed
    /// record is the same in every log of the group [VRR §4.2]. A replica
    /// seeded from a backup and the archive holds the records they held.
    fn disagreeing(&self, taken: &PrimaryLog) -> Option<u64> {
        let from = self.log.first().max(taken.after).saturating_add(1);
        let to = self.applied.min(self.op()).min(taken.op);
        (from..=to).find(|&at| {
            let index = at.saturating_sub(taken.after).checked_sub(1).and_then(|i| usize::try_from(i).ok());
            self.record(at) != index.and_then(|i| taken.log.get(i))
        })
    }

    /// \[DESIGN\] This replica refused, its log of another group's history
    /// from `at` (RULES.md D1493). It takes no further part, as one removed,
    /// and its database is retired, so it serves nothing of that history.
    fn foreign(&mut self, at: u64, out: &mut Vec<Output>) {
        self.status = Status::Removed;
        self.recovering = Recovering::default();
        self.persist_state(out);
        out.push(Output::Retire);
        out.push(Output::Event(ReplicaEvent::Foreign { at: Lsn(at) }));
    }

    /// A replica alone, the group's one member. It is normal in view 0, its
    /// log beginning where its database holds it, as no other holds more.
    /// It serves once the records it holds are committed and delivered.
    fn recover_alone(&mut self, out: &mut Vec<Output>) {
        let held = self.applied;
        if held > self.log.first() {
            self.log.retain_after(held);
            out.push(Output::Retain { through: Lsn(held) });
        }
        self.view = 0;
        self.commit = held.max(self.commit);
        self.lead = Lead { inherited: self.op(), ..Lead::default() };
        self.change = Change::default();
        self.recovered(out);
        out.push(Output::Event(ReplicaEvent::Recovered { view: 0, from: self.me }));
        if self.is_primary() {
            self.try_commit(out);
        }
        self.after_commit(out);
    }

    /// Normal in its view, its state written, the view told.
    fn recovered(&mut self, out: &mut Vec<Output>) {
        self.normal_view = self.view;
        self.status = Status::Normal;
        self.source = None;
        self.recovering = Recovering::default();
        self.persist_state(out);
        out.push(Output::Event(ReplicaEvent::ViewChanged { view: self.view, primary: self.primary_of(self.view) }));
    }
}

#[cfg(test)]
mod tests;
