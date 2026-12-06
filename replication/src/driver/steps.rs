//! The steps of the driver's core. Each input steps the consensus, and
//! each output it answers is carried out in order (RULES.md D55, D57).

use turborel::error::{Code, Result};

use super::effects::Effect;
use super::held::position;
use super::{Core, Handed};
use crate::{Input, Lsn, Output, Record, ReplicaId, Role, misuse};

impl Core {
    /// \[EXTENSION\] Sends `frame` to `to`. One to a replica the transport
    /// does not link, refused as no member's (SQLCODE -910), is dropped as
    /// one lost. Such a replica is of an epoch before, answered from outside
    /// the epoch, that no member of it knew (`vr/reconfigure.rs`).
    pub(super) fn send(&self, to: ReplicaId, frame: &Record) -> Result<()> {
        self.transport.send_shared(to, frame).or_else(|e| if e.code == Code::Api { Ok(()) } else { Err(e) })
    }

    /// Steps the consensus with `input`, and carries out what it answers. A
    /// failure is kept, after which the core takes nothing.
    pub(super) fn step(&mut self, input: Input) -> Result<()> {
        self.gate.stepping(&input);
        let mut out = Vec::new();
        self.consensus.step(input, &mut out);
        if let Some(e) = self.consensus.failed() {
            self.failed = Some(e.clone());
            return Err(e);
        }
        for output in out {
            if let Err(e) = self.carry(output) {
                self.failed = Some(e.clone());
                return Err(e);
            }
        }
        self.count_held();
        self.gate_reads();
        self.check_rejoined();
        Ok(())
    }

    /// Carries out `output`.
    pub(super) fn carry(&mut self, output: Output) -> Result<()> {
        match output {
            Output::Assigned(at) => self.assigned = Some(at),
            Output::Persist { at, record } => {
                self.journal.persist(at, &record)?;
                let kept = self.index(at).ok_or_else(|| misuse("a record persisted at a position let go"))?;
                self.records.truncate(kept);
                self.marks.truncate(kept);
                self.marks.push(record.len());
                self.records.push(record);
            }
            Output::Truncate { after } => {
                self.journal.truncate(after)?;
                let kept = self.index(after).map_or(0, |n| n.saturating_add(1));
                self.records.truncate(kept);
                self.marks.truncate(kept);
            }
            Output::Retain { through } => self.retain(through)?,
            Output::PersistState(state) => self.journal.persist_state(&state)?,
            Output::Mark { at, mark } => self.journal.mark(at, &mark)?,
            Output::Reach(configuration) => self.transport.reconfigure(&configuration)?,
            Output::Epoch { epoch, configuration } => {
                self.transport.reconfigure(&configuration)?;
                self.members.clone_from(&configuration);
                self.watch.epoch(epoch, &configuration);
            }
            Output::Retire => self.pending.push_back(Effect::Retire),
            Output::Lease { ticks } => self.leased(ticks),
            Output::Send { to, frame } => self.send(to, &frame)?,
            Output::Committed(through) => self.commit(through)?,
            Output::Deliver { through } => self.deliver_asked(through)?,
            Output::Outcome { at, kept } => {
                let record = self.doubted.remove(&at.0).ok_or_else(|| misuse("an outcome of a record this replica did not append"))?;
                self.watch.outcome(at, &record, kept);
            }
            Output::Role(role) => self.role(role),
            Output::FetchState { from } => self.fetch_from(from)?,
            Output::HandOver(answer) => self.handed = Handed::Answered(answer),
            Output::Rejoining => self.rejoining(),
            Output::Rejoined { through } => self.rejoined(through),
            Output::Event(event) => self.tell(&event),
        }
        Ok(())
    }

    /// `Deliver { through }`. \[DESIGN\] Its entry is written now, made
    /// durable by the next sync, and the database given the records once
    /// it is (RULES.md D4141).
    fn deliver_asked(&mut self, through: Lsn) -> Result<()> {
        let held = self.index(through).map_or(0, |n| n.saturating_add(1)).min(self.records.len());
        self.watch.committed((self.first, through), self.records.get(..held).unwrap_or_default());
        if through > self.delivered {
            self.delivered = through;
            self.journal.delivered(through)?;
        }
        self.asked = self.asked.max(through);
        self.owe_delivery();
        Ok(())
    }

    /// `Committed(through)`, with the syncs through it answered.
    pub(super) fn commit(&mut self, through: Lsn) -> Result<()> {
        self.committed = self.committed.max(through);
        // [DESIGN] A primary's database holds what it wrote, so it is given
        // what is committed through the last record held (RULES.md D1413).
        let delivered = through.min(self.op());
        if delivered > self.delivered {
            self.delivered = delivered;
            self.journal.delivered(delivered)?;
        }
        self.own.retain(|&at, _| at > through.0);
        let held = self.index(through).map_or(0, |n| n.saturating_add(1)).min(self.records.len());
        self.watch.committed((self.first, through), self.records.get(..held).unwrap_or_default());
        Ok(())
    }

    /// `Role`. A service begun has the database promoted. A service ended
    /// puts its records not committed in doubt, and has the database deposed.
    pub(super) fn role(&mut self, role: Role) {
        match role {
            Role::Primary { view } => {
                self.serving = Some(view);
                self.services.begin();
                if matches!(self.handed, Handed::Waiting) {
                    self.handed = Handed::Idle;
                }
                self.reconfigured = None;
                self.service_start = position(self.first, self.records.len());
                self.committed = self.committed.max(Lsn(self.service_start.0.saturating_sub(1)));
                self.pending.push_back(Effect::Serve(view));
            }
            Role::Backup => {
                self.end_service();
                self.serving = None;
                self.doubted.append(&mut self.own);
                self.pending.push_back(Effect::Stop);
                // \[DESIGN\] Its reads refused at once, before a frame the
                // step sends next can let a later view serve (RULES.md D1490).
                self.gate_reads();
            }
        }
    }
}
