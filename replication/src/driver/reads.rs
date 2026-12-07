//! \[DESIGN\] A primary's reads, confirmed by its consensus (RULES.md
//! D1417). The consensus tells how many ticks from a step its reads stay
//! confirmed (`Output::Lease`). The driver keeps that as the tick they
//! lapse at. The log its database writes to asks before each statement
//! (`GroupLog::confirm_reads`). The ask takes no lock. It reads two
//! atomics and the ticker's own count, the ticks due but not yet taken
//! among them, so a lease lapses on time while the driver's turns are
//! late. A replica that is no primary confirms every read, because stale
//! reads on a backup are its database's to serve. One deposed but not yet
//! opened again confirms none.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

use turborel::error::{Code, SqlError, SqlState};

use super::{Core, Driver};
use crate::Input;
use crate::vr::VIEW_TIMEOUT_TICKS;

/// \[DESIGN\] The most ticks a statement waits for its primary's group to
/// confirm its view again, its lease lapsed (RULES.md D1623). It is the
/// view timeout. A group that has not confirmed the primary by then has
/// begun to give it up, as its backups hear nothing from it.
pub const CONFIRM_TICKS: u64 = VIEW_TIMEOUT_TICKS;

/// What a read on the driver's database asks of it, shared without a
/// lock.
#[derive(Debug)]
pub(super) struct Reads {
    /// The tick reads lapse at, of the driver's count, and `u64::MAX` for
    /// never.
    until: AtomicU64,
    /// The ticks taken from the ticker.
    taken: AtomicU64,
    /// \[DESIGN\] Whether its replica, made again, has yet to rejoin its
    /// group, so no read or login is served (`driver/rejoin.rs`, RULES.md
    /// D4144).
    pub(super) held: AtomicBool,
}

impl Reads {
    /// Reads confirmed for ever, no tick taken.
    pub(super) fn new() -> Reads {
        Reads { until: AtomicU64::new(u64::MAX), taken: AtomicU64::new(0), held: AtomicBool::new(false) }
    }

    /// `ticks` more taken from the ticker.
    pub(super) fn took(&self, ticks: u64) {
        self.taken.fetch_add(ticks, Ordering::AcqRel);
    }
}

/// What a driver's core keeps of its reads. It holds the ticks its
/// consensus was stepped with, the tick they lapse at as it last told, and
/// where reads ask.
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

    /// `input` about to be stepped, a tick counted.
    pub(super) fn stepping(&mut self, input: &Input) {
        if matches!(input, Input::Tick | Input::LateTick) {
            self.stepped = self.stepped.saturating_add(1);
        }
    }

    /// \[DESIGN\] Reads and logins held, or let go, as the replica rejoins
    /// (RULES.md D4144).
    pub(super) fn hold(&self, held: bool) {
        self.reads.held.store(held, Ordering::Release);
    }

    /// The ticks stepped brought to those taken from the ticker, as a
    /// consensus made again begins. A journal that failed part way through
    /// the ticks taken left the rest not stepped, and a lease its new
    /// consensus tells counts from the ticks taken, or it would lapse
    /// before it began. The lease last told is kept, already lapsed.
    pub(super) fn caught_up(&mut self) {
        self.stepped = self.reads.taken.load(Ordering::Acquire);
    }
}

impl Core {
    /// `Output::Lease`, the reads confirmed for `ticks` from this step,
    /// told the reads at once, as a lease of none comes before the frames
    /// of a hand-over (RULES.md D1490).
    pub(super) fn leased(&mut self, ticks: u64) {
        self.gate.lease = Some(self.gate.stepped.saturating_add(ticks));
        self.gate_reads();
    }

    /// The tick reads lapse at, as the replica stands. While it serves as
    /// primary it is as the lease says, or never if its consensus tells
    /// none. While its database, deposed, still serves, it is at once. For
    /// a backup it is never.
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
    /// D1417), as the module's documentation describes.
    pub fn confirms_reads(&self) -> bool {
        let now = self.ticker.ticks_now(self.reads.taken.load(Ordering::Acquire));
        now < self.reads.until.load(Ordering::Acquire)
    }

    /// \[DESIGN\] Whether a read is confirmed now, or is within
    /// `CONFIRM_TICKS` while the replica still serves (RULES.md D1623). A
    /// lease lapses when a confirmation runs late, as it does on a slow
    /// processor. The primary beats on meanwhile and a quorum's echo
    /// confirms its view again, so the statement waits for that rather than
    /// failing. The confirmation is a fresh one, so the lease's guarantee
    /// is unchanged. The wait is counted in its own ticks, so a stall of
    /// the process within it counts as one (D1624). A driver whose ticks
    /// are not of real time, a simulator's, and the thread carrying out
    /// what the database is asked do not wait.
    pub fn confirms_reads_within(&self) -> bool {
        if self.confirms_reads() {
            return true;
        }
        let Some(period) = self.ticker.period() else { return false };
        if self.applying_here() {
            return false;
        }
        let (mut waited, mut tick) = (0_u64, Instant::now());
        while waited < CONFIRM_TICKS && self.serving().is_some() {
            self.wait_changed(period.saturating_sub(tick.elapsed()));
            if self.confirms_reads() {
                return true;
            }
            if tick.elapsed() >= period {
                (waited, tick) = (waited.saturating_add(1), Instant::now());
            }
        }
        false
    }

    /// \[DESIGN\] The view this replica serves as its primary with its
    /// reads confirmed now (RULES.md D1417), if it does. This shows it the
    /// group's primary, never the view it knows alone. A replica opened
    /// again from its persisted state still names itself primary of that
    /// view before it serves or learns a later one.
    pub fn confirmed_view(&self) -> Option<u64> {
        self.serving().filter(|_| self.confirms_reads())
    }

    /// \[DESIGN\] Why its transport's links fail to keep up with its
    /// ticks, if they do (`Transport::slow_links`, RULES.md D4061).
    pub fn slow_links(&self) -> Option<String> {
        self.transport.slow_links()
    }
}

/// The failure of a read its primary's lease does not confirm. It is a
/// connection's (SQLSTATE 08006), so its client connects again, to the
/// group's primary of the view now. It names the links' `cause`, if its
/// transport tells one, as links slower than the ticks allow keep a quorum
/// from confirming any lease (RULES.md D4061).
pub(super) fn unconfirmed(cause: Option<String>) -> SqlError {
    let unconfirmed =
        "[DESIGN] RULES.md D1417: this primary has not lately confirmed that a quorum of its group follows its view, so it serves no read";
    let message = cause.map_or_else(|| unconfirmed.to_owned(), |cause| format!("{unconfirmed}. {cause}"));
    SqlError::new(Code::Connection, message).with_state(SqlState::CONNECTION_FAILURE)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D1417, D4061. A read its lease does not
    /// confirm is refused as a connection lost, SQLSTATE 08006, and the
    /// refusal names the cause its transport tells, links slower than the
    /// ticks allow, after the lease's own rule. A transport that tells none
    /// leaves the refusal as it was.
    #[test]
    fn a_refusal_names_the_links_slow_for_the_ticks() {
        let plain = unconfirmed(None);
        assert_eq!(plain.state, Some(SqlState::CONNECTION_FAILURE));
        assert!(plain.msg.ends_with("so it serves no read"), "{}", plain.msg);
        let slow = unconfirmed(Some("[DESIGN] RULES.md D4061: slow".to_owned()));
        assert_eq!((slow.code, slow.state), (Code::Connection, Some(SqlState::CONNECTION_FAILURE)));
        assert!(slow.msg.contains("lately confirmed"), "{}", slow.msg);
        assert!(slow.msg.ends_with("serves no read. [DESIGN] RULES.md D4061: slow"), "{}", slow.msg);
    }

    /// Verifies: [DESIGN] RULES.md D1417, D1429. Ticks taken but not all
    /// stepped, as a journal failing part way leaves them, are caught up,
    /// so a lease told after counts from the ticks taken and confirms
    /// reads until it lapses. Regression test (R-TEST-7). A primary
    /// started again in place after its journal failed among its ticks
    /// confirmed no read again, its lease lapsing before it began.
    #[test]
    fn a_lease_after_ticks_not_stepped_counts_from_the_ticks_taken() {
        let reads = Arc::new(Reads::new());
        let mut gate = Gate::new(Arc::clone(&reads));
        reads.took(10_u64);
        for _ in 0_u32..7_u32 {
            gate.stepping(&Input::Tick);
        }
        gate.caught_up();
        gate.lease = Some(gate.stepped.saturating_add(5_u64));
        assert_eq!(gate.lease, Some(15_u64), "the lease counts from the ticks taken");
        assert!(reads.taken.load(Ordering::Acquire) < gate.lease.unwrap(), "it confirms reads now");
    }
}
