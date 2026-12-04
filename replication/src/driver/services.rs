//! \[EXTENSION\] The services of a replica, numbered as they begin, and
//! through where its log was committed as each ended (RULES.md D3112). A
//! promoted database writes through a log of its service alone
//! (`GroupLog`), so a sync is answered by what that service committed. A
//! later service's start, which counts the log it took over committed,
//! never answers a sync of a record an earlier service appended, which
//! that log may have replaced. They are kept in memory alone, and no
//! journal, record or frame holds them.

use std::collections::BTreeMap;

use super::Core;
use crate::Lsn;

/// \[EXTENSION\] Its services: the number of the last begun, and through
/// where the log was committed as each ended.
#[derive(Debug, Default)]
pub(crate) struct Services {
    /// The number of the last service begun, 0 before the first.
    last: u64,
    /// Through where each service ended was committed, by its number.
    ended: BTreeMap<u64, Lsn>,
}

impl Services {
    /// A service begins, and is given its number.
    pub(crate) fn begin(&mut self) -> u64 {
        self.last = self.last.saturating_add(1);
        self.last
    }

    /// The number of the last service begun.
    pub(crate) fn last(&self) -> u64 {
        self.last
    }

    /// The last service ends, with the log committed through `committed`.
    /// One ended already keeps where it ended.
    pub(crate) fn end(&mut self, committed: Lsn) {
        if self.last > 0 {
            self.ended.entry(self.last).or_insert(committed);
        }
    }

    /// Whether service `service` ended, and if so whether it had `through`
    /// committed as it ended. None while it goes on.
    pub(crate) fn ended_with(&self, service: u64, through: Lsn) -> Option<bool> {
        if let Some(&committed) = self.ended.get(&service) {
            return Some(committed >= through);
        }
        // A service before the last that was never seen ending ended with
        // nothing known committed of it.
        (service != self.last).then_some(false)
    }
}

impl Core {
    /// Its service, if it serves, ends with the log committed as it is.
    pub(super) fn end_service(&mut self) {
        if self.serving.is_some() {
            self.services.end(self.committed);
        }
    }
}
