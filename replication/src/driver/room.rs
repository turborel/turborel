//! \[DESIGN\] The room each member's files leave under its own
//! STORAGE.MAX_BYTES, told across the group (RULES.md D1483). A backup
//! applies what its group commits whatever its own limit, so the primary
//! is the one to refuse a change a member has no room for, with the same
//! SQLSTATE 53100 as its own limit gives, before that member's disk fills.
//!
//! Each driver looks at its database's room (`Standby::space`) each turn,
//! and sends it to every member over the group's own transport, in a frame
//! it tells from the consensus's by its first byte (`ROOM`), as a state
//! transfer's are. It sends it once it changes, at most once a tick, and
//! again every `REPORT_TICKS` unchanged, so one lost is soon made good.
//! Each driver keeps the last report of each member, and gives its
//! database the least room among the members its transport links
//! (`Standby::hold_group`). A primary's changes so fit every member it
//! sends its records to. A member that stops reporting, crashed or cut off,
//! is judged by the last room it told. A report of its own, sent back to
//! it as the transport sends to every member, is known by the number of its
//! start and taken for none.
//!
//! A report is the tag, the start's number, and the bytes the files hold
//! less the free pages, the reserve, and the limit, each eight bytes. One
//! malformed is dropped as one lost.
//!
//! \[DESIGN\] The database's own room also bounds the log the driver
//! keeps (RULES.md D3421, D3926). Retention keeps no more of the log
//! before the last checkpoint than the room the database's limit leaves
//! free (`Space::retained`), whatever REPLICATION.RETAIN_BYTES asks, so the
//! journal in `log/` stands within the limit beside the files. As the
//! bound first bites, and again as it bites at another value, the database
//! is told (`Standby::tell_bound`).

use std::collections::BTreeMap;

use turborel::bytes::{Put, Reader};
use turborel::db::Standby;
use turborel::diagnostics::StorageBound;
use turborel::files::{Space, UNBOUNDED};

use super::{Core, Driver};
use crate::ReplicaId;
use crate::vr::HEARTBEAT_TICKS;

/// \[DESIGN\] The first byte of a member's report of its room, beside the
/// state transfer's (`REQUEST`, `ANSWER`), taken in the registry of the
/// links' first bytes (RULES.md D1680).
pub const ROOM: u8 = crate::capabilities::tags::ROOM;

/// \[DESIGN\] The ticks after which a room unchanged is told again. They
/// are VR's ticks between a primary's heartbeats, the cadence at which the
/// group already sends again what may be lost [VRR §4.1 step 6].
const REPORT_TICKS: u64 = HEARTBEAT_TICKS;

/// What a report is called, were it to be named in an error.
const REPORT: &str = "report of a member's room";

/// What a driver keeps of the group's room.
#[derive(Debug)]
pub(super) struct Rooms {
    /// The number of this driver's start, which marks its own reports.
    start: u64,
    /// Its database's room, as last looked at, if it has one.
    own: Option<Space>,
    /// The bytes of that room a state transfer's staging held, as looked
    /// at with it (RULES.md D4271).
    staged: u64,
    /// The room it told last, and the ticks since.
    told: Option<(Space, u64)>,
    /// The last room each member told.
    heard: BTreeMap<ReplicaId, Space>,
    /// The bytes retention was last held to by the limit, if it was, and
    /// the bound to tell, once it bites anew.
    retained: (Option<u64>, Option<StorageBound>),
}

impl Rooms {
    /// None heard yet, for a driver whose start is numbered `start`.
    pub(super) fn new(start: u64) -> Rooms {
        Rooms { start, own: None, staged: 0, told: None, heard: BTreeMap::new(), retained: (None, None) }
    }

    /// \[DESIGN\] The bytes of the log before the last checkpoint that
    /// retention keeps of the `asked` REPLICATION.RETAIN_BYTES, held to
    /// the room its database's limit leaves free (RULES.md D3421, D3926). A bound that
    /// bites anew is kept to tell.
    pub(super) fn retained(&mut self, asked: u64) -> u64 {
        let Some(own) = self.own else { return asked };
        let kept = own.retained(asked);
        let bites = (kept < asked).then_some(kept);
        if bites != self.retained.0 {
            self.retained = (bites, bites.map(|held| StorageBound::Retained { kept: held, asked, max: own.max }));
        }
        kept
    }

    /// \[DESIGN\] Its database's room as last looked at, less what a
    /// state transfer's staging held then, if it has one. A fetch refused
    /// room lets its staging go, so the limit it tells counts the files
    /// kept alone (RULES.md D4271).
    pub(super) fn kept(&self) -> Option<Space> {
        self.own.map(|own| Space { used: own.used.saturating_sub(self.staged), ..own })
    }

    /// The report of `own`, as a frame.
    fn report(&self, own: Space) -> Vec<u8> {
        let mut out = vec![ROOM];
        out.put_u64(self.start);
        out.put_u64(own.used);
        out.put_u64(own.reserve);
        out.put_u64(own.max);
        out
    }

    /// The report `frame` from `from` kept, unless it is malformed or this
    /// driver's own.
    pub(super) fn heard(&mut self, from: ReplicaId, frame: &[u8]) {
        let mut r = Reader::new(frame, REPORT);
        let read = (r.u8(), r.u64(), r.u64(), r.u64(), r.u64(), r.finish());
        let (Ok(ROOM), Ok(start), Ok(used), Ok(reserve), Ok(max), Ok(())) = read else { return };
        if start != self.start {
            self.heard.insert(from, Space { used, reserve, max });
        }
    }

    /// The least room among `members`, as `Space::allows` gives it.
    fn least(&self, members: &[ReplicaId]) -> u64 {
        members.iter().filter_map(|m| self.heard.get(m)).map(Space::allows).min().unwrap_or(UNBOUNDED)
    }

    /// The frame to send this tick, if the room is to be told.
    fn due(&mut self) -> Option<Vec<u8>> {
        let own = self.own?;
        let since = match self.told {
            Some((told, since)) if told == own => since.saturating_add(1),
            Some(_) | None => REPORT_TICKS,
        };
        if since < REPORT_TICKS {
            self.told = Some((own, since));
            return None;
        }
        self.told = Some((own, 0));
        Some(self.report(own))
    }
}

impl Core {
    /// A tick's report of the room, sent to every member if it is due.
    pub(super) fn tell_room(&mut self) -> turborel::error::Result<()> {
        let Some(frame) = self.rooms.due() else { return Ok(()) };
        let frame = crate::Record::from(frame);
        for to in self.transport.members() {
            self.send(to, &frame)?;
        }
        Ok(())
    }
}

impl Driver {
    /// \[DESIGN\] Looks at the room of `db`, its database, to tell the
    /// group at the next tick, and gives `db` the least room the members
    /// told (RULES.md D1483). A driver failed still does, as its database
    /// keeps serving reads. A bound retention met anew is told to `db`
    /// (RULES.md D3421).
    ///
    /// \[DESIGN\] A driver failed takes no ticks, so it tells its room
    /// here, at each look, once it is due as at a tick (RULES.md D3662).
    /// Its jobs look each interval while it waits to be started again. So
    /// the group judges a member that takes no part by its limit as it now
    /// stands, raised or lowered since it failed, not by the room it told
    /// before.
    pub fn share_room(&self, db: &dyn Standby) {
        let (own, staged) = (db.space(), db.staged());
        let (least, bound) = {
            let mut core = self.core.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            core.rooms.own = own;
            core.rooms.staged = staged;
            if core.failed.is_some() {
                // A report the transport fails to send is lost as a frame
                // is, and told again `REPORT_TICKS` later. The driver's
                // failure, not this, is what its jobs tell.
                let _ = core.tell_room();
            }
            (core.rooms.least(&core.transport.members()), core.rooms.retained.1.take())
        };
        db.hold_group(least);
        if let Some(bound) = bound {
            db.tell_bound(bound);
        }
    }
}

// Unit tests of the reports kept and told (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
