//! The faults the world begins, at random from its seed or as a run of
//! many groups asks them of each group (`sim/cluster.rs`, RULES.md D1881).
//! A partition, a crash, a crash of the whole group and a disk filling
//! are the world's own. A link cut one way, a crash for a time and a
//! replica's clock skewed are what a node's fault does to the replica it
//! hosts.

use turborel_replication::ReplicaId;
use turborel_replication::driver::Ticker;

use super::super::super::Journal;
use super::super::{PER_MILLE, Weather};
use super::{Membership, World};

impl World {
    /// Begins faults at random, a partition, a stall and crashes, and gives
    /// the replicas crashed.
    pub(super) fn inject(&mut self) -> Vec<usize> {
        let faults = self.plan.faults;
        if !self.network.parted() && self.rng.chance(faults.partition) {
            let mut side = Vec::new();
            for &id in self.epochs.members() {
                if self.rng.chance(PER_MILLE / 2) {
                    side.push(id);
                }
            }
            let until = self.now + self.rng.between(1, faults.partition_moments);
            self.network.partition(side, until);
        }
        if faults.stall > 0 && self.now >= self.stalled_until && self.rng.chance(faults.stall) {
            self.stalled_until = self.now + self.rng.between(1, faults.stall_moments);
            self.report.stalls += 1;
        }
        if faults.deaf > 0 && !self.network.losing() && self.rng.chance(faults.deaf) {
            let members = self.epochs.members().to_vec();
            // \[DESIGN\] A deaf primary hears no quorum's echo, falls
            // silent and is replaced (RULES.md D4182), so the member made
            // deaf is a backup, never the last primary.
            let primary = self.checker.last_primary();
            let backups: Vec<ReplicaId> = members.iter().copied().filter(|&m| Some(m) != primary).collect();
            let (to, until) = (backups[self.rng.index(backups.len())], self.now + self.rng.between(1, faults.deaf_moments));
            self.network.deafen(to, &members, until);
            self.report.deafened += 1;
        }
        self.part();
        let mut crashed = Vec::new();
        for index in 0..self.nodes.len() {
            if self.nodes[index].up && self.rng.chance(faults.crash) {
                self.crash(index);
                crashed.push(index);
            }
        }
        // The chance is drawn only where the plan asks it, so every other
        // plan's seeds make the runs they made before.
        if faults.whole > 0 && self.rng.chance(faults.whole) {
            let up: Vec<usize> = (0..self.nodes.len()).filter(|&index| self.nodes[index].up).collect();
            for index in up {
                self.crash(index);
                crashed.push(index);
            }
            self.report.wholes += 1;
        }
        crashed
    }

    /// \[DESIGN\] While no link is cut, cuts links both ways at random, or
    /// a member not the last primary off alone, as `Faults::parting` asks
    /// (RULES.md D4182, D4183). A chance is drawn only where the plan asks
    /// it, so every other plan's seeds make the runs they made before.
    fn part(&mut self) {
        let (partial, lone) = self.plan.faults.parting;
        if (partial == 0 && lone == 0) || self.network.cutting() {
            return;
        }
        let members = self.epochs.members().to_vec();
        let until = self.now + self.rng.between(1, self.plan.faults.partition_moments);
        let mut cut = Vec::new();
        if self.rng.chance(partial) {
            for (at, &a) in members.iter().enumerate() {
                cut.extend(members.iter().skip(at + 1).filter(|_| self.rng.chance(PER_MILLE / 2)).map(|&b| (a, b)));
            }
        } else if let Some(primary) = self.checker.last_primary().filter(|_| self.rng.chance(lone)) {
            let others: Vec<ReplicaId> = members.iter().copied().filter(|&m| m != primary).collect();
            if let Some(&alone) = others.get(self.rng.index(others.len().max(1))) {
                cut.extend(members.iter().filter(|&&m| m != alone).map(|&m| (alone, m)));
            }
        }
        if cut.is_empty() {
            return;
        }
        for &(a, b) in &cut {
            self.network.cut(a, b, until);
            self.network.cut(b, a, until);
        }
        self.report.parted += 1;
        self.note(cut[0].0, &format!("links {cut:?} cut both ways until moment {until}"));
    }

    /// Fills disks of members up at random, each for a while, so long as
    /// fewer than half the members' are full. It gives the replicas whose
    /// disks filled, each with `true`.
    pub(super) fn fill(&mut self) -> Vec<(usize, bool)> {
        let faults = self.plan.faults;
        if faults.disk_full == 0 {
            return Vec::new();
        }
        let members = self.epochs.members().to_vec();
        let most = members.len().saturating_sub(1) / 2;
        let mut full = self.nodes.iter().filter(|n| n.disk.lock().unwrap().full_until > self.now).count();
        let mut filled = Vec::new();
        for index in 0..self.nodes.len() {
            let node = &self.nodes[index];
            let room = node.disk.lock().unwrap().full_until == 0;
            if full >= most || !node.up || !room || !members.contains(&node.id) || !self.rng.chance(faults.disk_full) {
                continue;
            }
            let until = self.now + self.rng.between(1, faults.full_moments);
            let mut disk = node.disk.lock().unwrap();
            disk.full_until = until;
            disk.filled = true;
            drop(disk);
            let id = node.id;
            full += 1;
            self.report.fills += 1;
            self.note(id, &format!("its disk filled, until moment {until}"));
            filled.push((index, true));
        }
        filled
    }

    /// Ends the faults. The partition is healed and the network made
    /// reliable. Every full disk is given room at the next moment, and
    /// every replica down is made again at the next moment.
    pub(super) fn end_faults(&mut self) {
        self.network.heal();
        self.stalled_until = 0;
        for node in &self.nodes {
            let mut disk = node.disk.lock().unwrap();
            if disk.full_until != 0 {
                disk.full_until = self.now + 1;
            }
        }
        self.weather = Weather { drop: 0, duplicate: 0, late: 0, ..self.weather };
        for node in self.nodes.iter_mut().filter(|n| n.membership != Membership::Spare) {
            node.up_at = node.up_at.min(self.now + 1);
        }
    }

    /// Replica `index` crashes. Of its writes waiting, some reached the
    /// disk. Its frames waiting and ticks are lost, and it stays down a
    /// while. Its driver and database are lost with it, which the drivers'
    /// side lets go. A member's journal may be lost, while no other replica
    /// is recovering and no reconfiguration is pending, as either would
    /// make two recovering at once. One that left the group keeps its
    /// journal, as nothing would answer its recovery. Where the host
    /// `seeds`, a journal lost may be seeded with the group's first records
    /// committed instead (`sim/seeding.rs`), kept for its database.
    pub fn crash(&mut self, index: usize) {
        let down = self.rng.between(1, self.plan.faults.down_moments);
        let calm = self.calm();
        let member = self.epochs.members().contains(&self.nodes[index].id);
        let whole = !self.recovering_any() && !self.epochs.pending_any();
        let lose = self.rng.chance(self.plan.faults.lose_journal) && member && whole;
        let seeding = lose && self.seeds && self.plan.faults.seed > 0 && self.rng.chance(self.plan.faults.seed);
        let seed = seeding.then(|| super::super::seeding::chosen(&mut self.rng, self.checker.committed()));
        let node = &mut self.nodes[index];
        {
            let mut disk = node.disk.lock().unwrap();
            let reached = self.rng.below(u64::try_from(disk.due.len()).unwrap() + 1);
            disk.journal.crash(usize::try_from(reached).unwrap());
            disk.due.clear();
            if lose {
                disk.journal = seed.as_deref().map_or_else(Journal::default, super::super::seeding::journal);
                node.journal_lost = true;
                self.report.journals_lost += 1;
                self.report.seeded += u64::from(seed.is_some());
            }
        }
        node.inbox.clear();
        node.link.take();
        node.ticks.take();
        node.up = false;
        (node.down_at, node.up_at) = (self.now, if calm { self.now + 1 } else { self.now + down });
        self.report.crashes += 1;
        let id = node.id;
        self.note(id, &super::super::seeding::told(seed.as_deref(), lose));
        if let Some(records) = seed {
            self.seeded.push((index, records));
        }
    }

    /// Whether replica `index` is up.
    pub fn up(&self, index: usize) -> bool {
        self.nodes[index].up
    }

    /// Cuts the link from replica `from` to replica `to`, by index, for
    /// `moments`.
    pub fn cut(&mut self, from: usize, to: usize, moments: u64) {
        let (a, b) = (self.nodes[from].id, self.nodes[to].id);
        let until = self.now + moments;
        self.network.cut(a, b, until);
        self.note(a, &format!("its link to replica {} cut until moment {until}", b.0));
    }

    /// Replica `index` crashes and stays down `moments`, or until the calm.
    pub fn crash_for(&mut self, index: usize, moments: u64) {
        self.crash(index);
        if !self.calm() {
            self.nodes[index].up_at = self.now + moments.max(1);
        }
    }

    /// Replica `index` ticks every `period` moments, as its node's clock
    /// runs fast or slow.
    pub fn skew(&mut self, index: usize, period: u64) {
        self.nodes[index].period = period.max(1);
    }

    /// The members of the latest epoch, as replica ids.
    pub fn member_ids(&self) -> Vec<ReplicaId> {
        self.epochs.members().to_vec()
    }
}
