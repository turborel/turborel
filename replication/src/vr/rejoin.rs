//! \[DESIGN\] A replica made again from its journal serves nothing until
//! it has rejoined its group (RULES.md D4144, D4145). [VRR §4.3] has a
//! replica that recovers take no part and answer no client until it has
//! learned the group's state from a quorum, since what it held before a
//! crash may be lost. Here a replica's journal keeps its view and records
//! through a crash, but its database is given the records only through
//! its last delivered entry that lasted (D4140), and a primary commits
//! before its own copy is durable [VRR §4.1]. So its database, opened
//! again, may hold less than it served. It tells its driver
//! `Output::Rejoining` as it first opens, and its database then takes no
//! login and serves no read.
//!
//! It rejoins once it is normal in a view by the group's word. That is a
//! view it entered by a view change, a recovery or a state transfer, each
//! of which the group's members answer, or the view it held as it was
//! made again once it hears that view's primary, normal. It then tells
//! `Output::Rejoined` with its op-number. A view's log as the replica
//! enters it reaches every record committed in an earlier view [VRR
//! §4.2], and in the view it held, its primary's commit-number only grows,
//! so whatever it served before the crash is within. The driver serves
//! once its database holds the log through it. Should that view end
//! first, its records past the commit-number may never commit, so each
//! later view it enters tells again, and the latest is waited for.

use super::{Status, Vr};
use crate::{Lsn, Output};

/// Where a replica stands in its rejoining.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Made new, it never rejoins.
    #[default]
    New,
    /// Made again, it is yet to tell `Rejoining` as it first opens.
    Opening,
    /// Made again and opened, it tells each view it rejoins in.
    Opened,
}

/// What a replica made again keeps of its rejoining.
#[derive(Debug, Default)]
pub(super) struct Rejoin {
    /// Where it stands.
    phase: Phase,
    /// Whether it was normal after its last step.
    normal: bool,
    /// Whether it heard its view's primary, normal, since it last told.
    heard: bool,
    /// The view it was made again normal in, if it was.
    made_normal_in: Option<u64>,
    /// The view it last told `Rejoined` in.
    told: Option<u64>,
}

impl Rejoin {
    /// Of a replica made again from its journal.
    pub(super) fn made_again() -> Rejoin {
        Rejoin { phase: Phase::Opening, ..Rejoin::default() }
    }

    /// Its view's primary heard, `normal` whether it is normal in it.
    pub(super) fn heard(&mut self, normal: bool) {
        self.heard |= normal;
    }
}

impl Vr {
    /// The view a replica made again is normal in as it is made, if it
    /// is, which it did not enter by its group's word.
    pub(super) fn made_again_in(&mut self) {
        self.rejoin.made_normal_in = (self.status == Status::Normal).then_some(self.view);
    }

    /// `Rejoining` told as a replica made again first opens. It counts as
    /// normal already only in the view it was made again normal in. One
    /// normal in a view it entered while its database opened, by a view
    /// change, a recovery or a state transfer, entered it by its group's
    /// word, though it is that view's primary and hears no other.
    pub(super) fn rejoining(&mut self, out: &mut Vec<Output>) {
        if self.rejoin.phase == Phase::Opening {
            self.rejoin.phase = Phase::Opened;
            self.rejoin.normal = self.status == Status::Normal && self.rejoin.made_normal_in == Some(self.view);
            out.push(Output::Rejoining);
        }
    }

    /// `Rejoined` told, after a step, once a replica made again is normal
    /// in a view it entered or whose primary it heard, unless told in that
    /// view already.
    pub(super) fn tell_rejoined(&mut self, out: &mut Vec<Output>) {
        let (normal, view, op) = (self.status == Status::Normal, self.view, self.op());
        let rejoin = &mut self.rejoin;
        if rejoin.phase != Phase::Opened {
            return;
        }
        let entered = normal && !rejoin.normal;
        rejoin.normal = normal;
        if !normal || rejoin.told == Some(view) || !(entered || rejoin.heard) {
            return;
        }
        rejoin.told = Some(view);
        rejoin.heard = false;
        out.push(Output::Rejoined { through: Lsn(op) });
    }
}
