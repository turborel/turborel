//! \[EXTENSION\] Replication for Turborel (RULES.md D57). A database's log,
//! catalog and durable files are kept on several replicas, as opaque bytes.
//!
//! Replication orders, stores and moves bytes it never decodes. What a
//! record means, and how it is applied, is the core's one replay. Its own
//! extension points are traits, each a contract its implementations are
//! tested against (R-SAFE-3).
//!
//! * [`Consensus`] is a protocol that orders records, as a deterministic
//!   state machine, with no I/O, clock or thread of its own. [`Vr`],
//!   Viewstamped Replication, is the first.
//! * [`Transport`] moves frames between replicas.
//! * [`StateTransfer`] is how an export of a database crosses to a replica
//!   too far behind for the log alone.
//! * [`Journal`] is where a replica keeps what its consensus has it
//!   persist. [`LogJournal`], kept in a core `Log`, is the first.
//!
//! [`ReplicatedLog`] is a core `Log` over a consensus and a journal, of a
//! replica alone, which drives its consensus itself. [`ReplicatedLogs`]
//! makes it the log of a database kept in a directory. [`Driver`] joins a
//! replica of a group. It holds its consensus, journal and transport and
//! the core's `Standby` seam of its database, which writes to the driver's
//! log ([`GroupLog`]). A job of the thread manager (D55, [`DriverJob`])
//! runs its turns. [`seed_member`] seeds a new member's journal from a
//! backup and the archive before it first starts (D1492). [`service`] is
//! the log service, groups whose members hold a database's log and no
//! database, written by a client apart from them (D3100).
//!
//! # Sources
//!
//! Protocol steps are quoted from these, and cited as shown.
//!
//! ```text
//! [VRR §4.1]  B. Liskov, J. Cowling, "Viewstamped Replication Revisited",
//!             MIT-CSAIL-TR-2012-021, 2012, section 4.1
//! [VR88]      B. Oki, B. Liskov, "Viewstamped Replication: A New Primary
//!             Copy Method to Support Highly-Available Distributed
//!             Systems", PODC 1988, pp. 8-17
//! ```
//!
//! Where Turborel departs from \[VRR\], the code says so, with the reason.

pub mod capabilities;
mod consensus;
pub mod driver;
pub mod grouped;
mod journal;
mod log;
pub mod plugin;
mod seed;
pub mod service;
mod storage;
mod transfer;
mod transport;
pub mod vr;

pub use capabilities::Capabilities;
pub use consensus::{Consensus, Input, Output, Recovered};
pub use driver::{Driver, DriverJob, GroupLog, GroupLogs, Joined, Lag, Make, Parts};
pub use journal::{Journal, LogJournal, SyncWait};
pub use log::{MakeAlone, ReplicatedLog, TICKS_ALONE};
pub use seed::{JournalSeed, seed_member};
pub use storage::{ALONE, JOURNAL, ReplicatedLogs, STORAGE_NAME, vr_alone};
pub use transfer::{ANSWER, BLOCK, Fetching, PIECE, PageDifferences, REQUEST, StateTransfer, WholeFiles, staging_dir};
pub use transport::{SILENT_TICKS, Transport};
pub use turborel::log::Lsn;
pub use vr::{Vr, VrOptions};

/// \[EXTENSION\] An error of the host's use of the crate (SQLCODE -910),
/// saying `why` (RULES.md D57).
pub(crate) fn misuse(why: &str) -> turborel::error::SqlError {
    turborel::error::SqlError::new(turborel::error::Code::Api, format!("[EXTENSION] RULES.md D57: {why}"))
}

/// \[DESIGN\] A record of the log, or a frame, its bytes shared (RULES.md
/// D3301). The consensus's window, the driver's log and the frames that
/// carry them hold the one copy, each a count of it, so the log a replica
/// keeps in memory is held once, and a frame sent to several members, or
/// sent again, once too.
pub type Record = std::sync::Arc<[u8]>;

/// \[EXTENSION\] A replica, by its number among the members of a group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ReplicaId(pub u32);

/// \[EXTENSION\] A member of a group's configuration (RULES.md D57,
/// reconfiguration). It has its number, and where its node takes frames,
/// as REPLICATION.MEMBERS names it, `host:port`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Member {
    /// Its number, never given to another node of the group.
    pub id: ReplicaId,
    /// Where its node takes the others' frames.
    pub address: String,
}

/// \[EXTENSION\] A group's configuration, its members by number [VRR §7].
pub type Configuration = Vec<Member>;

/// \[EXTENSION\] A reconfiguration marked on a record of the log, the
/// last of its epoch. It holds the epoch it begins, and that epoch's
/// members [VRR §7].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mark {
    /// The epoch the reconfiguration begins.
    pub epoch: u64,
    /// Its members.
    pub configuration: Configuration,
}

/// \[EXTENSION\] What a replica's database is to do, as consensus decides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Serve as primary in `view`, and take changes, whose records it
    /// appends (the core's `Standby::promote`).
    Primary {
        /// The view it is primary of.
        view: u64,
    },
    /// Stop serving as primary. Its records not yet committed are in doubt,
    /// each resolved by an [`Output::Outcome`] (the core's depose).
    Backup,
}

/// \[EXTENSION\] What a consensus reports for the operator, beside what the
/// driver acts on (diagnostics, RULES.md D40).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplicaEvent {
    /// The replica entered `view`, in which `primary` orders records.
    ViewChanged {
        /// The view.
        view: u64,
        /// Its primary.
        primary: ReplicaId,
    },
    /// A frame was refused unread, as malformed or from no member.
    FrameRefused {
        /// The replica it came from, as the transport says.
        from: ReplicaId,
        /// Why, as the error's message.
        why: String,
    },
    /// A record was appended while this replica serves as no primary. The
    /// driver appends only between `Role(Primary)` and `Role(Backup)`.
    AppendRefused,
    /// \[EXTENSION\] The replica's journal held no state, lost or never
    /// written. It recovers from the group before it takes part [VRR
    /// §4.3], and tells the view it then enters.
    Recovering,
    /// \[EXTENSION\] The replica recovered. It is normal in `view`, with the
    /// log of `from`, that view's primary, or its own, a new group's.
    Recovered {
        /// The view it is normal in.
        view: u64,
        /// Whose log it holds.
        from: ReplicaId,
    },
    /// \[EXTENSION\] The replica entered `epoch`, whose members are
    /// `configuration` [VRR §7]. It is told as the replica opens, and at
    /// each reconfiguration committed.
    Reconfigured {
        /// The epoch.
        epoch: u64,
        /// Its members.
        configuration: Configuration,
    },
    /// \[EXTENSION\] The replica is no member of the epoch entered, and the
    /// new members hold the state. It takes no further part, and its
    /// database is retired [VRR §7].
    Removed,
    /// \[EXTENSION\] The replica, recovering, holds a record its database
    /// holds committed at `at` that the primary's log holds otherwise, as
    /// a member seeded from another group's backup does (RULES.md D1493).
    /// It takes no further part, and its database is retired.
    Foreign {
        /// The first position the two disagree at.
        at: Lsn,
    },
}

/// \[EXTENSION\] What became of a primary asked to hand its primacy to a
/// member (`Input::HandOver`, RULES.md D1490).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandOver {
    /// Begun. The replica stopped serving and started the view change to
    /// `view`, whose primary is the member asked.
    Begun {
        /// The view.
        view: u64,
    },
    /// Refused, as the replica serves as no primary, reconfigures or hands
    /// over already.
    NotServing,
    /// Refused, as the member asked is no member of the epoch.
    NoMember,
    /// Refused, as the member asked is this replica, the primary already.
    Primary,
    /// Refused, as the member asked was not heard within a lease, did not
    /// hold every record committed, or did not come to hold every record,
    /// all committed, within a view timeout.
    Behind,
}

/// \[EXTENSION\] A number no earlier start of a replica had, from the
/// clock, the nonce of a recovery (`Vr::restart`).
pub fn nonce() -> u64 {
    transfer::stamp()
}
