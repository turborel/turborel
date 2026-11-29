//! \[DESIGN\] A primary's reads, confirmed by its consensus (RULES.md
//! D1417): the consensus tells how many ticks from a step its reads stay
//! confirmed (`Output::Lease`), which the driver keeps as the tick they
//! lapse at, and the log its database writes to asks before each
//! statement (`GroupLog::confirm_reads`). The ask takes no lock: two
//! atomics and the ticker's own count, the ticks due but not yet taken
//! among them, so a lease lapses on time while the driver's turns are
//! late. A replica that is no primary confirms every read, stale reads on
//! a backup being its database's to serve; one deposed but not yet opened
//! again, none.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use turborel::error::{Code, SqlError, SqlState};

use super::{Core, Driver};
use crate::Input;

/// What a read on the driver's database asks of it, shared without a
/// lock.
#[derive(Debug)]
pub(super) struct Reads {
    /// The tick reads lapse at, of the driver's count; `u64::MAX` for
    /// never.
    until: AtomicU64,
    /// The ticks taken from the ticker.
    taken: AtomicU64,
}

impl Reads {
    /// Reads confirmed for ever, no tick taken.
    pub(super) fn new() -> Reads {
        Reads { until: AtomicU64::new(u64::MAX), taken: AtomicU64::new(0) }
    }

    /// `ticks` more taken from the ticker.
    pub(super) fn took(&self, ticks: u64) {
        self.taken.fetch_add(ticks, Ordering::AcqRel);
    }
}

/// What a driver's core keeps of its reads: the ticks its consensus was
/// stepped with, the tick they lapse at as it last told, and where reads
/// ask.
#[derive(Debug)]
pub(super) struct Gate {
    stepped: u64,
    lease: Option<u64>,
    reads: Arc<Reads>,
}

impl Gate {
    /// Of `reads`, no tick stepped, no lease told.
    pub(super) fn new(reads: Arc<Reads>) -> Gate {
        Gate { stepped: 0, lease: None, reads }
    }

    /// `input` about to be stepped: a tick counted.
    pub(super) fn stepping(&mut self, input: &Input) {
        if *input == Input::Tick {
            self.stepped = self.stepped.saturating_add(1);
        }
    }
}

impl Core {
    /// `Output::Lease`: the reads confirmed for `ticks` from this step.
    pub(super) fn leased(&mut self, ticks: u64) {
        self.gate.lease = Some(self.gate.stepped.saturating_add(ticks));
    }

    /// The tick reads lapse at, as the replica stands: as the lease says
    /// while it serves as primary, or for ever if its consensus tells
    /// none; at once while its database, deposed, still serves; never
    /// for a backup.
    pub(super) fn gate_reads(&self) {
        let until = if self.serving.is_some() {
            self.gate.lease.unwrap_or(u64::MAX)
        } else if self.promoted {
            0
        } else {
            u64::MAX
        };
        self.gate.reads.until.store(until, Ordering::Release);
    }
}

impl Driver {
    /// \[DESIGN\] Whether a read on its database is confirmed now (RULES.md
    /// D1417): see the module's documentation.
    pub fn confirms_reads(&self) -> bool {
        let now = self.ticker.ticks_now(self.reads.taken.load(Ordering::Acquire));
        now < self.reads.until.load(Ordering::Acquire)
    }

    /// \[DESIGN\] The view this replica serves as its primary with its
    /// reads confirmed now (RULES.md D1417), if it does: what shows it the
    /// group's primary, never the view it knows alone, which a replica
    /// opened again from its persisted state still names itself primary
    /// of before it serves or learns a later one.
    pub fn confirmed_view(&self) -> Option<u64> {
        self.serving().filter(|_| self.confirms_reads())
    }
}

/// The failure of a read its primary's lease does not confirm: a
/// connection's (SQLSTATE 08006), so its client connects again, to the
/// group's primary of the view now.
pub(super) fn unconfirmed() -> SqlError {
    SqlError::new(
        Code::Connection,
        "[DESIGN] RULES.md D1417: this primary has not lately confirmed that a quorum of its group follows its view, so it serves no read",
    )
    .with_state(SqlState::CONNECTION_FAILURE)
}
