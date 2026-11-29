//! \[EXTENSION\] How a transaction reads [ISO/IEC 9075:1992 §4.28, §14.1
//! GR5] (RULES.md D29). It reads at a snapshot, and its reads may be
//! checked at commit. Its participants are told both
//! (`TableStorage::read_mode`).

use std::sync::atomic::Ordering;

use super::{Timestamp, Txn};
use crate::error::Result;

/// \[EXTENSION\] How a transaction reads [ISO/IEC 9075:1992 §4.28, §14.1
/// GR5] (RULES.md D29).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Reading {
    /// SERIALIZABLE reads at one snapshot, and every read is checked at commit.
    #[default]
    Serializable,
    /// REPEATABLE READ reads at one snapshot, and its reads are not checked at commit.
    Snapshot,
    /// READ COMMITTED and READ UNCOMMITTED read as `Snapshot` does, at a
    /// snapshot taken as each statement begins.
    Statement,
}

/// \[EXTENSION\] How a transaction reads from now, as an engine is told
/// (`TableStorage::read_mode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadMode {
    /// The timestamp it reads at.
    pub snapshot: Timestamp,
    /// Whether what it reads is checked at commit.
    pub checked: bool,
}

impl Txn {
    /// The timestamp it reads at now.
    pub(crate) fn snapshot(&self) -> Timestamp {
        self.snapshot.load(Ordering::SeqCst)
    }

    /// Whether it reads at one snapshot, its own, as SERIALIZABLE and
    /// REPEATABLE READ do.
    pub(crate) fn one_snapshot(&self) -> bool {
        self.reading != Reading::Statement
    }

    /// How it reads now, as its participants are told.
    pub(crate) fn read_mode(&self) -> ReadMode {
        ReadMode { snapshot: self.snapshot(), checked: self.reading == Reading::Serializable || self.checking.load(Ordering::SeqCst) }
    }

    /// Tells each participant how it reads now. Its bookkeeping is not
    /// locked across the engines' calls (RULES.md R-ERR-4).
    pub(super) fn tell_participants(&self) -> Result<()> {
        let joined = self.state()?.joined.clone();
        let mode = self.read_mode();
        joined.iter().try_for_each(|j| j.storage.read_mode(self.id, mode))
    }

    /// \[EXTENSION\] Below SERIALIZABLE, makes its reads checked at commit
    /// from now if `on`, and no longer if not. Constraints are checked, and
    /// referential actions run, serializably at every level [ISO/IEC
    /// 9075:1992 §4.28].
    ///
    /// # Errors
    ///
    /// A participant's, told.
    pub(crate) fn check_reads(&self, on: bool) -> Result<()> {
        if self.reading == Reading::Serializable || self.checking.swap(on, Ordering::SeqCst) == on {
            return Ok(());
        }
        self.tell_participants()
    }
}
