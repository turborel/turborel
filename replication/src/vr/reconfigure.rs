//! \[EXTENSION\] VR's reconfiguration [VRR §7] (RULES.md D57). The group's
//! members change while it runs, in epochs. The primary, asked by its
//! database (`Input::Reconfigure`), appends the database's record of it
//! as the last of the epoch, marked with the next epoch's members. It
//! takes no record after it, and serves on until the mark is committed,
//! so its database learns the commit.
//!
//! Once the mark is committed, every replica that learns so enters the
//! next epoch, in view 0, its members the mark's. A member of it is normal
//! there, and the first of them is its primary, which serves once the log
//! it took over is committed and delivered. A replica that is no member is
//! leaving. \[DESIGN\] It is told removed as it learns so, and its database
//! retired then, so it serves no client from there on, however long the
//! new members take (RULES.md D3330). It answers the new members' GETSTATE
//! and RECOVERY, and the state transfers they fetch out of its retired
//! database, until it hears EPOCHSTARTED from a quorum of them, normal in
//! the epoch. It is then removed, and answers nothing more.
//!
//! \[DESIGN\] These are the departures.
//! * New members join by the recovery protocol (`vr/recovery.rs`), not
//!   STARTEPOCH. Started with their node's settings naming the new
//!   members, they recover from those normal in the epoch, adopting its
//!   configuration from the response.
//! * The old primary's database takes no change after the
//!   reconfiguration (SQLCODE -917). It is deposed as the epoch is
//!   entered, until the next epoch's primary serves.
//! * A replica behind an epoch, told by a message of a later one, fetches
//!   the log from the sender, whose NEWSTATE carries the epoch's
//!   configuration. It enters the epoch as it learns the mark committed.

use super::frame::{EpochStarted, Message};
use super::{Change, Lead, Status, Vr, refuse};
use crate::{Configuration, Lsn, Mark, Member, Output, Record, ReplicaEvent, ReplicaId};

impl Vr {
    /// `Input::Reconfigure`. The primary, serving, appends `record` marked
    /// a reconfiguration to `configuration`, as the epoch's last, and
    /// nothing more. It serves on until the mark is committed, so its
    /// database learns the commit, and then is deposed as the epoch is
    /// entered. \[DESIGN\] A configuration adding a member numbered no
    /// higher than every number the group gave is refused, so a number
    /// names one member for the life of the group (RULES.md D1421).
    pub(super) fn reconfigure(&mut self, record: Record, configuration: Configuration, out: &mut Vec<Output>) {
        let given_again = configuration.iter().any(|m| !self.members.contains(&m.id) && m.id.0 <= self.highest);
        // Nor while a hand-over is asked (RULES.md D1490).
        let busy = self.reconfiguring() || self.lead.handing.is_some();
        // Nor if its new members could not recover (RULES.md D2935).
        let kept = members_of(&configuration).iter().filter(|m| self.members.contains(m)).count();
        let stranded = !crate::grouped::joinable(kept, members_of(&configuration).len());
        if !self.lead.serving || busy || configuration.is_empty() || given_again || stranded {
            out.push(Output::Event(ReplicaEvent::AppendRefused));
            return;
        }
        self.append_marked(record, Some(configuration), out);
    }

    /// The members `configuration` names adopted, the highest number the
    /// group gave raised to theirs and to `highest`, told by a member.
    fn adopt_members(&mut self, configuration: &Configuration, highest: u32) {
        self.members = members_of(configuration);
        self.configuration.clone_from(configuration);
        self.highest = self.highest.max(highest).max(self.members.last().map_or(0, |id| id.0));
    }

    /// Whether this replica is behind its epoch, its commit-number before
    /// the mark the epoch began at. The epoch was then adopted from behind
    /// (`adopt_behind`). So its log, whatever it holds at the mark's
    /// position, is of the epoch before. It takes part in no view change of
    /// the epoch, nor answers for its log, until it fetched the state of a
    /// member. A replica that entered the epoch had the mark committed.
    pub(super) fn behind_epoch(&self) -> bool {
        self.commit < self.epoch_began
    }

    /// Whether the log holds a reconfiguration not yet entered. No record
    /// is appended after it, and no primary serves, until its epoch is
    /// entered. A mark let go with the log by a view change, uncommitted,
    /// holds nothing back.
    pub(super) fn reconfiguring(&self) -> bool {
        self.log.next_mark(self.entered_through()).is_some()
    }

    /// A frame from `from`, no member of this epoch, this replica not
    /// leaving it.
    /// * Recovering, its members its node's setting only, this replica
    ///   takes the RECOVERYRESPONSE of whoever answers.
    /// * A RECOVERY is a new member's, of an epoch this replica has not
    ///   entered. It waits, sent again at the member's heartbeats.
    /// * A frame of a later epoch has this replica learn it.
    /// * Of an earlier epoch, a GETSTATE is answered with the state, by
    ///   which the asker learns the epoch. Another frame is answered with
    ///   EPOCHSTARTED, by which the sender asks.
    /// * Of this epoch, a GETSTATE, a replica leaving's, is answered
    ///   EPOCHSTARTED, by which it counts the members normal in the epoch.
    ///   A NEWSTATE or NEEDSTATE from the replica asked for the state is
    ///   taken. Any other answer, come late from a replica that left, is
    ///   dropped. Another frame is refused.
    ///
    /// An answer to a replica the transport does not link, one this replica
    /// was never in a group with, is dropped by the driver. A member that
    /// was in a group with it is answered.
    pub(super) fn taken_outside(&mut self, from: ReplicaId, (epoch, message): (u64, Message), out: &mut Vec<Output>) {
        if self.status == Status::Recovering {
            if let Message::RecoveryResponse(m) = message
                && m.replica == from
            {
                self.on_recovery_response(m, epoch, out);
            }
            return;
        }
        if matches!(message, Message::Recovery(_)) {
            return;
        }
        if epoch > self.epoch {
            return self.later_epoch(epoch, from, &message, out);
        }
        let (earlier, kind) = (epoch < self.epoch, message.kind());
        match message {
            Message::GetState(m) => {
                if m.replica == from && earlier {
                    self.on_get_state(m, epoch, out);
                } else if m.replica == from || earlier {
                    self.tell_left(from, out);
                } else {
                    self.refuse_outsider(from, (epoch, kind), out);
                }
            }
            // The answer of the replica this one asked for the state, one
            // leaving the epoch, which answers as a member does. Another is
            // an answer to a GETSTATE or RECOVERY this replica sent before
            // it entered the epoch, come late from a replica that left it.
            Message::NewState(m) => {
                if self.source == Some(from) {
                    self.on_new_state(m, out);
                }
            }
            Message::NeedState(m) => {
                if self.source == Some(from) {
                    self.on_need_state(from, &m, out);
                }
            }
            // An EPOCHSTARTED is a nudge come late, which a member needs not.
            Message::RecoveryResponse(_) | Message::EpochStarted(_) => {}
            // A member left behind asks for a view change at its timer, so
            // it learns of the epoch by the answer (D1620).
            Message::Prepare(_)
            | Message::PrepareOk(_)
            | Message::Commit(_)
            | Message::StartViewChange(_)
            | Message::DoViewChange(_)
            | Message::StartView(_)
            | Message::AskChange(_)
            | Message::ChangeAnswer(_) => self.tell_or_refuse(from, (earlier, epoch, kind), out),
            Message::Recovery(_) => self.refuse_outsider(from, (epoch, kind), out),
        }
    }

    /// Tells `from`, a member of an `earlier` epoch, that it left, or else
    /// refuses its frame of `kind` of `epoch`.
    fn tell_or_refuse(&self, from: ReplicaId, (earlier, epoch, kind): (bool, u64, &str), out: &mut Vec<Output>) {
        if earlier {
            self.tell_left(from, out);
        } else {
            self.refuse_outsider(from, (epoch, kind), out);
        }
    }

    /// Refuses a frame of `kind` of `epoch` from `from`, no member of this
    /// replica's epoch.
    fn refuse_outsider(&self, from: ReplicaId, (epoch, kind): (u64, &str), out: &mut Vec<Output>) {
        let why = format!(
            "[EXTENSION] RULES.md D57: a {kind} of epoch {epoch} from replica {}, no member of epoch {}, which this replica is {:?} in",
            from.0, self.epoch, self.status
        );
        refuse(from, &why, out);
    }

    /// The commit-number having advanced, each mark committed and not yet
    /// entered enters its epoch, in order. One of an epoch not after this
    /// replica's, a mark of an epoch it passed by a state transfer, is
    /// passed.
    pub(super) fn check_epoch(&mut self, out: &mut Vec<Output>) {
        loop {
            let Some((at, mark)) = self.log.next_mark(self.entered_through()) else { return };
            if at > self.commit {
                return;
            }
            let mark = mark.clone();
            if mark.epoch <= self.epoch {
                self.epoch_began = at;
                continue;
            }
            self.enter_epoch(at, mark, out);
        }
    }

    /// The position of the last mark entered, the epoch's first position
    /// less one, as every mark before the log's first position was entered
    /// before the log was retained there.
    fn entered_through(&self) -> u64 {
        self.epoch_began.max(self.log.first())
    }

    /// Enters the epoch `mark`, marked at `at`, begins, as the module's
    /// documentation says. A replica leaving the epoch before, learning this
    /// one, is removed, as the epoch it was leaving started and moved on. It
    /// was told so as it began leaving. One no member of this epoch leaves
    /// it, told so now (`leave`).
    fn enter_epoch(&mut self, at: u64, mark: Mark, out: &mut Vec<Output>) {
        let was_leaving = self.status == Status::Leaving;
        let Mark { epoch, configuration } = mark;
        self.depose(out);
        // The mark is the last record of the epoch before. Records after
        // it, held while the mark was not known committed, were appended
        // in that epoch, by a primary behind the reconfiguration, and never
        // committed. The epoch's primary appends at those positions. Known
        // committed past the mark, from a log of the epoch, they are the
        // epoch's, and kept.
        if self.op() > at && self.commit <= at {
            out.push(Output::Truncate { after: Lsn(at) });
            self.log.truncate_to(at);
            self.durable = self.durable.min(at);
        }
        self.epoch = epoch;
        self.epoch_began = at;
        let before = self.members.clone();
        self.adopt_members(&configuration, 0);
        let leaving: Vec<ReplicaId> = before.into_iter().filter(|id| !self.members.contains(id)).collect();
        self.view = 0;
        self.normal_view = 0;
        self.lead = Lead { inherited: self.op(), ..Lead::default() };
        self.change = Change::default();
        self.timers.heard = 0;
        self.asked = None;
        self.source = None;
        self.started.clear();
        if self.members.contains(&self.me) {
            self.status = Status::Normal;
        } else if was_leaving {
            self.status = Status::Removed;
        } else {
            self.status = Status::Leaving;
        }
        self.persist_state(out);
        out.push(Output::Epoch { epoch: self.epoch, configuration: configuration.clone() });
        out.push(Output::Event(ReplicaEvent::Reconfigured { epoch: self.epoch, configuration }));
        if self.status == Status::Leaving {
            leave(out);
        }
        if self.status == Status::Normal {
            out.push(Output::Event(ReplicaEvent::ViewChanged { view: 0, primary: self.primary_of(0) }));
            self.tell_started(&leaving, out);
            // The epoch's primary serves once it delivered the log it took
            // over, which, serving before, it did not.
            self.deliver(out);
        }
    }

    /// Adopts the epoch `mark` begins, at `began`, from behind. This
    /// replica's log does not reach the mark, so it is in a transfer,
    /// taking part in no view change of the epoch, until it fetched the
    /// state of a member. `Vr::restart` sees that by the commit-number its
    /// state keeps, before the mark [VRR §7]. No member of the epoch, it is
    /// leaving it, needing no state, and told so (`leave`).
    fn adopt_behind(&mut self, (began, highest): (u64, u32), mark: Mark, out: &mut Vec<Output>) {
        if mark.epoch <= self.epoch {
            return;
        }
        let was_leaving = self.status == Status::Leaving;
        let Mark { epoch, configuration } = mark;
        self.epoch = epoch;
        self.epoch_began = began;
        self.adopt_members(&configuration, highest);
        self.view = 0;
        self.normal_view = 0;
        self.started.clear();
        if !self.members.contains(&self.me) {
            // Leaving an epoch before, it is removed, because the epoch
            // after it started and moved on.
            self.status = if was_leaving { Status::Removed } else { Status::Leaving };
            self.asked = None;
        }
        let left = self.status == Status::Leaving && !was_leaving;
        self.persist_state(out);
        out.push(Output::Epoch { epoch, configuration: configuration.clone() });
        out.push(Output::Event(ReplicaEvent::Reconfigured { epoch, configuration }));
        if left {
            leave(out);
        }
    }

    /// EPOCHSTARTED to each of `leaving`, the members of the epoch before
    /// that are no members of this one.
    fn tell_started(&self, leaving: &[ReplicaId], out: &mut Vec<Output>) {
        let started =
            Message::EpochStarted(EpochStarted { replica: self.me, configuration: self.configuration.clone(), commit: self.commit });
        for &to in leaving.iter().filter(|&&id| id != self.me) {
            self.send(to, &started, out);
        }
    }

    /// Leaving, asks the epoch's members whether they are normal in it, by
    /// a GETSTATE, which one normal answers with EPOCHSTARTED too. So a
    /// replica that missed EPOCHSTARTED is removed all the same. One in a
    /// later epoch answers with its state, by which this replica learns the
    /// epoch after the one it is leaving, and is removed.
    pub(super) fn ask_started(&mut self, out: &mut Vec<Output>) {
        self.asked = Some(self.commit);
        let get = Message::GetState(super::frame::GetState { view: self.view, op: self.commit, replica: self.me });
        for &to in self.members.iter().filter(|&&id| id != self.me) {
            self.send(to, &get, out);
        }
    }

    /// A frame from a replica behind this epoch, a member of it or of the
    /// epoch before, or leaving this one. It is answered EPOCHSTARTED once
    /// this replica is in the epoch, normal or leaving. By that one behind
    /// the epoch asks for the state, and one leaving counts the members
    /// normal in it. A replica leaving is not among them.
    pub(super) fn tell_left(&self, from: ReplicaId, out: &mut Vec<Output>) {
        if matches!(self.status, Status::Normal | Status::Leaving) {
            let started = EpochStarted { replica: self.me, configuration: self.configuration.clone(), commit: self.commit };
            self.send(from, &Message::EpochStarted(started), out);
        }
    }

    /// An EPOCHSTARTED from a member of the epoch. Leaving, this replica is
    /// removed once a quorum of them are normal in it, heard from each. It
    /// is also removed when told by one whose commit-number is past the mark
    /// the epoch began at, because a record of the epoch was committed,
    /// which a quorum of its members took, normal in it. \[DESIGN\] So a replica that hears
    /// only some of the members, cut off from the rest, learns it is
    /// removed from one that hears a quorum (RULES.md D1421). It was told
    /// so, and its database retired, as it began leaving (RULES.md D3330).
    pub(super) fn on_epoch_started(&mut self, m: &EpochStarted, out: &mut Vec<Output>) {
        if self.status != Status::Leaving || !self.members.contains(&m.replica) {
            return;
        }
        self.started.insert(m.replica);
        if self.started.len() >= self.quorum() || m.commit > self.epoch_began {
            self.status = Status::Removed;
            self.persist_state(out);
        }
    }

    /// A message of `epoch`, later than this replica's, from `from`.
    ///
    /// The log is fetched from the sender, whose NEWSTATE carries the
    /// epoch's configuration. The sender may be one this replica cannot
    /// reach, no member of its epoch and not an EPOCHSTARTED's, which
    /// carries the members to reach. The log is then fetched from the
    /// primary of its view, or from every other member if that is this
    /// replica, and those in the later epoch or leaving it answer. A
    /// NEEDSTATE answering has the sender's state fetched. The epoch is
    /// entered as the mark is learned committed. A replica serving is
    /// deposed first. One asking already asks no more.
    pub(super) fn later_epoch(&mut self, epoch: u64, from: ReplicaId, message: &Message, out: &mut Vec<Output>) {
        if self.status == Status::Recovering {
            return;
        }
        match message {
            Message::NewState(m) => return self.take_epoch_state(epoch, m.clone(), out),
            Message::NeedState(m) => {
                // Behind the sender's window, its epoch is adopted first.
                // So a crash meanwhile leaves this replica behind in the
                // epoch, not in the one before. Then its state is fetched,
                // and the log after it from it.
                if matches!(self.status, Status::Transfer | Status::Leaving) && self.asked == Some(m.op) {
                    self.adopt_behind((m.began, m.highest), Mark { epoch, configuration: m.configuration.clone() }, out);
                    if self.status == Status::Transfer {
                        self.fetch_state_from(from, out);
                    }
                }
                return;
            }
            Message::EpochStarted(m) => {
                // The sender may be new to the group, unknown to this
                // replica's transport, so the epoch's members are linked.
                out.push(Output::Reach(m.configuration.clone()));
            }
            Message::Prepare(_)
            | Message::PrepareOk(_)
            | Message::Commit(_)
            | Message::StartViewChange(_)
            | Message::DoViewChange(_)
            | Message::StartView(_)
            | Message::GetState(_)
            | Message::Recovery(_)
            | Message::RecoveryResponse(_)
            | Message::AskChange(_)
            | Message::ChangeAnswer(_) => {}
        }
        if matches!(self.status, Status::Transfer | Status::Leaving) && self.asked == Some(self.commit) {
            return;
        }
        let reachable = self.members.contains(&from) || matches!(message, Message::EpochStarted(_));
        if self.status == Status::Leaving {
            // Leaving still, it asks for the state, by which this replica
            // learns the epoch and is removed.
            self.source = reachable.then_some(from);
            self.get_state(self.commit, out);
            return;
        }
        self.depose(out);
        self.status = Status::Transfer;
        self.lead = Lead::default();
        self.change = Change::default();
        self.timers.heard = 0;
        self.asked = None;
        self.source = reachable.then_some(from);
        self.get_state(self.commit, out);
    }

    /// A NEWSTATE of a later epoch, answering this replica's GETSTATE, in a
    /// transfer or leaving. The log after its commit-number is replaced by
    /// the sender's, the marks among them kept. The sender's commit-number
    /// is learned, which is past the mark the sender's epoch began at. The
    /// epochs are entered through the marks, as `check_epoch` finds them
    /// committed. If the sender's mark is before the log fetched, the epoch
    /// is entered by the configuration the message tells.
    fn take_epoch_state(&mut self, epoch: u64, m: super::frame::NewState, out: &mut Vec<Output>) {
        if !matches!(self.status, Status::Transfer | Status::Leaving) || m.after > self.commit || m.after < self.log.first() {
            return;
        }
        if !self.install(m.after, (m.log, m.marks), out) {
            return;
        }
        self.asked = None;
        self.highest = self.highest.max(m.highest);
        // The sender entered its epoch at the mark it began at, which was
        // committed then. So its log through it is committed, whatever
        // commit-number the sender knows now, made again from its journal.
        let known = m.commit.max(m.began).min(self.op());
        if known > self.commit {
            self.commit = known;
        }
        self.check_epoch(out);
        if self.epoch < epoch && m.began <= self.commit {
            self.enter_epoch(m.began, Mark { epoch, configuration: m.configuration }, out);
        }
        if self.status == Status::Transfer {
            // Within the epoch after all, it takes the log fetched as a
            // later view's would be.
            self.enter_view(self.commit, out);
            out.push(Output::Event(ReplicaEvent::ViewChanged { view: self.view, primary: self.primary_of(self.view) }));
        }
        if self.status == Status::Normal {
            if self.is_primary() {
                self.deliver(out);
            } else {
                self.acknowledge(out);
            }
            self.after_commit(out);
        }
    }
}

/// \[DESIGN\] The replica begins leaving the group, as it learned an epoch
/// that does not name it, from the epoch it enters or from a member's
/// answer. Its database is retired and it is told removed at once, so it
/// serves no client from here on, though the new members may take long to
/// be normal (RULES.md D3330). It answers them still, out of its log and
/// its retired database's export, until they are, and is then removed
/// without a word more, told once. Its state, persisted before, says it
/// leaves, so its database is retired again as it is started again.
pub(super) fn leave(out: &mut Vec<Output>) {
    out.push(Output::Retire);
    out.push(Output::Event(ReplicaEvent::Removed));
}

/// The members of `configuration`, by number, each once.
pub(super) fn members_of(configuration: &[Member]) -> Vec<ReplicaId> {
    let mut members: Vec<ReplicaId> = configuration.iter().map(|m| m.id).collect();
    members.sort_unstable();
    members.dedup();
    members
}
