//! \[DESIGN\] A replica made again takes no login and serves no read
//! until it has rejoined its group and its database holds what the group
//! had committed (RULES.md D4144, D4145) [VRR §4.3]. Its consensus tells
//! `Output::Rejoining` as it opens and `Output::Rejoined` as it rejoins,
//! with the position its database must hold the log through. Until then a
//! login and a statement's reads are refused with SQLSTATE 08T02, as while
//! the database is opened again (D2918), so a client tries the next host
//! or this one again. The hold is kept in an atomic, as reads ask it with
//! no lock. A consensus that tells neither is never held. Nor is a replica
//! whose database found its files closed cleanly (`Driver::opened_clean`),
//! since a clean close made all it served durable, so it holds no less.
//! Only one that stopped without closing may have served more than it
//! holds.

use std::sync::atomic::Ordering;

use turborel::error::{Code, SqlError, SqlState};

use super::{Core, Driver};
use crate::Lsn;

/// What a replica's rejoining holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Rejoin {
    /// Nothing, it serves.
    Free,
    /// Its database found its files closed cleanly, so it serves even
    /// made again.
    Clean,
    /// Made again, it has yet to rejoin.
    Waiting,
    /// Rejoined, it serves once its database holds the log through this.
    Until(Lsn),
}

impl Core {
    /// `Output::Rejoining`, the replica held.
    pub(super) fn rejoining(&mut self) {
        if self.rejoin == Rejoin::Clean {
            self.rejoin = Rejoin::Free;
            return;
        }
        self.rejoin = Rejoin::Waiting;
        self.gate.hold(true);
    }

    /// `Output::Rejoined`, the replica held until its database holds the
    /// log through `through`, if it is held. The latest told is waited for.
    pub(super) fn rejoined(&mut self, through: Lsn) {
        if matches!(self.rejoin, Rejoin::Waiting | Rejoin::Until(_)) {
            self.rejoin = Rejoin::Until(through);
        }
    }

    /// Lets the replica serve once its database holds the log through
    /// where it waits for, as each step and each install ends.
    pub(super) fn check_rejoined(&mut self) {
        if let Rejoin::Until(through) = self.rejoin
            && self.holds >= through
        {
            self.rejoin = Rejoin::Free;
            self.gate.hold(false);
        }
    }
}

impl Driver {
    /// \[DESIGN\] Tells it that its database found its files closed
    /// cleanly (`Database::opened_clean`), before it joins it, so its
    /// replica made again is not held while it rejoins (RULES.md D4144).
    pub fn opened_clean(&self) {
        let mut core = self.core.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if core.rejoin == Rejoin::Free {
            core.rejoin = Rejoin::Clean;
        }
    }

    /// \[DESIGN\] Whether its replica, made again, has yet to rejoin its
    /// group, so its database takes no login and serves no read (RULES.md
    /// D4144). It takes no lock.
    pub fn rejoining(&self) -> bool {
        self.reads.held.load(Ordering::Acquire)
    }
}

/// The refusal of a login or a read while the replica rejoins. It is the
/// refusal of a database being opened again (SQLSTATE 08T02, RULES.md
/// D2918), so its client connects again.
pub(super) fn not_rejoined() -> SqlError {
    let why = "[DESIGN] RULES.md D4144: the replica was made again and has not yet rejoined its group, so connect again";
    SqlError::new(Code::Connection, why).with_state(SqlState::REOPENING)
}
