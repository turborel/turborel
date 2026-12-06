//! \[EXTENSION\] What a replica of a group reports, as an event (RULES.md
//! D57). Its changes are told apart from the other events, as they are many.

use super::Level;

/// \[EXTENSION\] What a replica of a group reports (`Event::Replica`,
/// RULES.md D57). It reports its consensus's view changes and refusals,
/// its database serving or stopped, and its transport's links to the other
/// members.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplicaChange {
    /// The replica entered `view`, in which `primary` orders records.
    ViewChanged {
        /// The view.
        view: u64,
        /// The member that is its primary.
        primary: u32,
    },
    /// The database serves as primary of `view`.
    Serving {
        /// The view.
        view: u64,
    },
    /// The database stopped serving. It was deposed, and opened again in
    /// place.
    Stopped,
    /// A frame was refused unread, as malformed or from no member.
    FrameRefused {
        /// The member the transport says sent it.
        from: u32,
        /// Why.
        why: String,
    },
    /// A record was appended while the replica serves as no primary.
    AppendRefused,
    /// The replica's journal held no state, lost or never written. It
    /// recovers from the group before it takes part, and tells the view it
    /// then enters.
    Recovering,
    /// The replica recovered. It is normal in `view`, and holds the log of
    /// its primary `from`, or of its own database as the group's one member.
    Recovered {
        /// The view.
        view: u64,
        /// The member whose log it holds.
        from: u32,
    },
    /// The replica entered `epoch`, whose members are `members`. It enters
    /// one as it opens, and at each reconfiguration committed.
    EpochEntered {
        /// The epoch.
        epoch: u64,
        /// Its members, `number=host:port`, by commas.
        members: String,
    },
    /// The replica is no member of the epoch entered, and the new members
    /// hold the state. It takes no further part, and its database serves
    /// nothing until the server is stopped.
    Removed,
    /// The transport's link to a member is up, so frames reach it.
    Connected {
        /// The member.
        member: u32,
    },
    /// The transport's link to a member went down, or could not be made.
    /// It is tried again.
    Disconnected {
        /// The member.
        member: u32,
        /// Why.
        why: String,
    },
    /// \[DESIGN\] The transport's link to a member starts dropping frames,
    /// as those waiting for it that a newer frame cannot replace would pass
    /// its bound of `bound` bytes (RULES.md D3303). It is told at most
    /// once a minute for each link, with the frames dropped since it was
    /// last told. The consensus sends again what it needs.
    SendsDropped {
        /// The member.
        member: u32,
        /// The link's bound, in bytes.
        bound: u64,
        /// The frames dropped since the link last told, this one among them.
        dropped: u64,
    },
    /// \[DESIGN\] The transport's link to a member is slow for the
    /// replica's ticks (RULES.md D4061). Its round trip, or its handshake,
    /// took past half the three ticks a step of making it has, or an
    /// attempt to make it ran out unfinished. It is told once as the link
    /// turns slow by each measure, so an operator sees why before the
    /// group stops taking transactions.
    SlowLink {
        /// The member.
        member: u32,
        /// What was measured, `round trip`, `handshake` or `unfinished
        /// handshake`.
        measured: &'static str,
        /// The milliseconds it took.
        millis: u64,
        /// REPLICATION.TICK_MS.
        tick_ms: u64,
    },
    /// A connection to the transport's listener was not taken. Its TLS
    /// failed, it began with no hello, or it named no other member.
    ConnectionRefused {
        /// Where it came from.
        peer: String,
        /// Why.
        why: String,
    },
    /// The database installed a state transfer of the primary's, behind
    /// what the others retain of the log, and holds the log through
    /// `position`.
    StateInstalled {
        /// The position.
        position: u64,
    },
    /// \[EXTENSION\] A state transfer of member `member`'s, or asked by it,
    /// was refused, as `why` tells (RULES.md D3624). Its export's records
    /// ended before its log begins, so it left the request unanswered, or
    /// the export fetched was not whole, so it was let go and is fetched
    /// again.
    StateRefused {
        /// The member asked, or asking.
        member: u32,
        /// Why, `behind`, `not whole` or `before` first.
        why: String,
    },
    /// \[DESIGN\] The database, to serve `view` as its primary, holds the
    /// log through `holds` of the `op` it took over, so it serves once it
    /// is given the rest (RULES.md D3804).
    ServeWaits {
        /// The view.
        view: u64,
        /// Through where the database holds the log.
        holds: u64,
        /// The last position of the log taken over.
        op: u64,
    },
    /// \[DESIGN\] The state transfer the replica fetches from `from`, an
    /// export of `bytes`, was refused room by its STORAGE.MAX_BYTES, and
    /// waits. A limit of `needs` would admit it, its files as they stood,
    /// the export staged and copied into place. It is told as a fetch is
    /// first refused, and at most once a minute after. A limit raised has
    /// it fetch again at once (RULES.md D3660, D3661).
    TransferRefused {
        /// The member it fetches from.
        from: u32,
        /// The bytes of the export.
        bytes: u64,
        /// The STORAGE.MAX_BYTES that would admit it.
        needs: u64,
    },
    /// \[EXTENSION\] The node's directory was seeded from `backup` and the
    /// archive before its replica joined, its database holding the log
    /// through `position` (RULES.md D1492).
    Seeded {
        /// The backup's id.
        backup: String,
        /// The position.
        position: u64,
    },
    /// \[EXTENSION\] The replica was refused, as its database holds a
    /// record committed at `position` that the group's log holds otherwise.
    /// Its database serves nothing (RULES.md D1493).
    Foreign {
        /// The position.
        position: u64,
    },
    /// \[DESIGN\] Its database, opened to follow, found the log its
    /// replica keeps lost, ending at `ends`, before `needs`, the position
    /// before which its last checkpoint needs every record, as when `log/`
    /// was removed. Its files are kept, none opened, and it serves nothing
    /// until it takes its group's state (RULES.md D3806).
    LogLost {
        /// Where the log ends.
        ends: u64,
        /// The position before which the last checkpoint needs every record.
        needs: u64,
    },
    /// \[DESIGN\] The owner recovery staged in the node's directory was
    /// logged by the group, so every member holds the owner's new password,
    /// and the request is removed (RULES.md D2913).
    OwnerRecovered,
    /// \[DESIGN\] The owner recovery staged in the node's directory was
    /// dropped unasked, as the owner's password was changed past the one
    /// the node noted (RULES.md D2912).
    OwnerRecoverySuperseded,
    /// \[DESIGN\] The node, taken out of its group, serves as a new group
    /// of one, in `epoch` (RULES.md D2914).
    TakenOut {
        /// The epoch.
        epoch: u64,
    },
}

impl ReplicaChange {
    /// How much the change matters.
    pub fn level(&self) -> Level {
        match self {
            ReplicaChange::ViewChanged { .. }
            | ReplicaChange::Serving { .. }
            | ReplicaChange::Stopped
            | ReplicaChange::Connected { .. }
            | ReplicaChange::EpochEntered { .. }
            | ReplicaChange::Recovered { .. }
            | ReplicaChange::StateInstalled { .. }
            | ReplicaChange::Seeded { .. }
            | ReplicaChange::OwnerRecovered
            | ReplicaChange::TakenOut { .. } => Level::Info,
            ReplicaChange::FrameRefused { .. }
            | ReplicaChange::StateRefused { .. }
            | ReplicaChange::ServeWaits { .. }
            | ReplicaChange::Recovering
            | ReplicaChange::Removed
            | ReplicaChange::AppendRefused
            | ReplicaChange::Disconnected { .. }
            | ReplicaChange::SendsDropped { .. }
            | ReplicaChange::SlowLink { .. }
            | ReplicaChange::ConnectionRefused { .. }
            | ReplicaChange::TransferRefused { .. }
            | ReplicaChange::OwnerRecoverySuperseded => Level::Warning,
            ReplicaChange::Foreign { .. } | ReplicaChange::LogLost { .. } => Level::Error,
        }
    }
}
