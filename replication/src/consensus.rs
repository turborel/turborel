//! \[EXTENSION\] The consensus protocol, an extension point (RULES.md D57,
//! R-SAFE-3). It is a deterministic state machine that orders opaque
//! records. It does no I/O, reads no clock and starts no thread. Its driver feeds it
//! [`Input`]s and carries out the [`Output`]s it answers with.

use std::collections::BTreeMap;

use turborel::error::SqlError;

use crate::{Capabilities, Configuration, HandOver, Lsn, Mark, Record, ReplicaEvent, ReplicaId, Role};

/// \[EXTENSION\] A consensus protocol, as a state machine.
///
/// The contract tests and the simulator of `turborel-test-support` check
/// this contract for every implementation.
/// * Deterministic. `step` depends only on the state and the input. Two
///   machines made alike and fed the same inputs answer the same outputs.
/// * Total. `step` never panics, whatever the input. A frame malformed or
///   from no member is refused with an event, and changes nothing else.
/// * Positions. An `Append` taken answers `Assigned(n)` and then
///   `Persist { at: n, .. }` of the same record, `n` one past the last
///   position of the log. One refused answers an event and nothing else.
///   A record has the same position on every replica, and positions
///   follow order (the log contract clause of D57).
/// * Commit. `Committed(n)` is answered only while the replica serves
///   as primary, between `Role(Primary { .. })` and `Role(Backup)`, never
///   for a smaller `n` than before, and only once a quorum of replicas
///   holds every record through `n` durably. `Role(Primary { .. })` is
///   answered only once every record the replica's log holds is
///   committed, so it commits them all. A record appended in one
///   service and not committed in it is resolved by one `Outcome`, once
///   the replica knows whether the log keeps it.
/// * Delivery. `Deliver { through }` names records committed and durable
///   on this replica, which the driver gives the core's replay in order.
///   The records the replica appended itself as primary are never
///   delivered to it while it serves. The driver tells where its database
///   holds the log as it is opened (`Opened`), from its files when the
///   replica starts, and again once deposed (`Role(Backup)`). Delivery
///   then names only records after that position.
/// * The journal. The driver carries out the outputs in order. Each
///   `Persist`, `Truncate` and `Retain` changes its journal of records.
///   `PersistState` writes the protocol's own state, and makes it and every
///   journal output before it durable at once, before the next output is
///   carried out.
///   Each `Persist`, once durable, is answered by one `Persisted(at)`, in
///   the order of the `Persist`s. After a crash the driver remakes the
///   machine from what its journal holds ([`Recovered`]).
/// * Frames. `Send` frames may be lost, delayed, duplicated or reordered
///   by the transport, and the protocol sends again what it needs.
///   They never begin with the driver's own first bytes, `REQUEST`,
///   `ANSWER` and `ROOM`, 0xF0 to 0xF2.
/// * Reads. A `Lease` told a primary lapses before any later view can
///   serve, so no replica reads at a state a later view's primary changed
///   (RULES.md D1417).
/// * Hand-overs. Each `HandOver` is answered by one `Output::HandOver`. A
///   hand-over begun has the replica stop serving, `Role(Backup)` and a
///   `Lease` of none, before any frame of the view change it starts
///   (RULES.md D1490).
pub trait Consensus: Send {
    /// Its name, as the operator sees it, such as `"vr"`. It is borrowed
    /// of the consensus, so one a plug-in names is not kept past it.
    fn name(&self) -> &str;
    /// Takes one input, and adds to `out` what the driver is to do, in
    /// order.
    fn step(&mut self, input: Input, out: &mut Vec<Output>);
    /// \[EXTENSION\] Where it stands, in words, for diagnostics. A
    /// simulator's violation names it. By default it says nothing.
    fn describe(&self) -> String {
        String::new()
    }
    /// \[EXTENSION\] Whether it is in a view change now, for a simulator
    /// that ends a program more often then. The default is never.
    fn changing_view(&self) -> bool {
        false
    }
    /// \[EXTENSION\] Why it can take no more input, if it cannot. That is so
    /// of a consensus served by a process that failed (RULES.md D273), whose
    /// step answered nothing. The driver reads it after each step and
    /// halts. By default it never fails, for a consensus in the database's
    /// process.
    fn failed(&self) -> Option<SqlError> {
        None
    }
    /// \[EXTENSION\] Of a primary in its view's normal status, its last
    /// position, and each other member's that it knows the member holds,
    /// as its acknowledgements tell, so REPLICAS shows each one's lag
    /// (RULES.md D1489). None of a replica that is not such a primary. By
    /// default it is none, and REPLICAS shows no lag.
    fn progress(&self) -> Option<(Lsn, Vec<(ReplicaId, Lsn)>)> {
        None
    }
    /// \[DESIGN\] Told that the link to `member` speaks `capabilities`, as
    /// its transport agreed in its hello, once at first and again as it
    /// changes (RULES.md D1682). A consensus asks nothing of a member that
    /// the capabilities it lacks would answer. By default it is not told.
    fn spoken(&mut self, _member: ReplicaId, _capabilities: Capabilities) {}
    /// \[DESIGN\] The bytes of records it holds that its driver's window
    /// does not share, such as the logs of other members a view change
    /// weighs, which the driver counts against the memory budget (RULES.md
    /// D3308). By default none, for a consensus that holds no other copy.
    fn held_beyond(&self) -> usize {
        0
    }
}

/// \[EXTENSION\] What a driver tells a consensus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    /// The primary's database appended a record.
    Append(Record),
    /// A frame arrived from another replica.
    Received {
        /// The replica the transport says sent it.
        from: ReplicaId,
        /// The frame, unread.
        frame: Vec<u8>,
    },
    /// The driver's timer, a tick, at an interval the protocol's options
    /// count in.
    Tick,
    /// \[DESIGN\] A tick the driver took late, at once with others, as it
    /// did not run while they came due (RULES.md D1624). Time passes by it
    /// as by a `Tick`, but a backup counts no silence of its primary in it.
    /// A plug-in's consensus is given it as a `Tick`.
    LateTick,
    /// The journal made the record at this position durable, one for each
    /// `Persist`, in their order.
    Persisted(Lsn),
    /// The core's replay applied the records through this position.
    Applied(Lsn),
    /// A state transfer installed an export whose database holds the log
    /// through `holds`, and whose checkpoint `records`, the exporter's log
    /// after `holds`, recover it. The log before `holds` is in the
    /// database's files, and `records` replace the log after it.
    Installed {
        /// The position the export's database holds the log through.
        holds: Lsn,
        /// The exporter's records after it, in order, with which its
        /// checkpoint is recovered.
        records: Vec<Record>,
    },
    /// \[EXTENSION\] The database holds every record through this position
    /// in its files, and the driver keeps no more of the log before it than
    /// its retention says (RULES.md D57). The records through it may go.
    Retain(Lsn),
    /// \[EXTENSION\] The database, serving, asks for the group to be
    /// reconfigured to `configuration` [VRR §7]. `record`, the database's
    /// own record of it, is appended as the last of the epoch, marked. No
    /// record is appended after it until the next epoch's primary serves.
    Reconfigure {
        /// The database's record of the reconfiguration.
        record: Vec<u8>,
        /// The members of the next epoch.
        configuration: Configuration,
    },
    /// \[EXTENSION\] The core's database, opened from its files (as the
    /// replica starts, or again once deposed), holds the log through this
    /// position, every record of it committed. Delivery resumes after it.
    Opened(Lsn),
    /// \[EXTENSION\] The database, serving, asks that primacy pass to this
    /// member by one view change (RULES.md D1490). It is answered by one
    /// `Output::HandOver`, at once or once the member holds every record.
    HandOver(ReplicaId),
}

/// \[EXTENSION\] What a consensus tells its driver to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Output {
    /// The position of the record just appended, which the log's `append`
    /// returns.
    Assigned(Lsn),
    /// Write `record` to the journal at `at`, the position after its last.
    Persist {
        /// Its position.
        at: Lsn,
        /// The record, opaque.
        record: Record,
    },
    /// \[EXTENSION\] Remove the journal's records after `after`. It takes
    /// effect with the `PersistState` that follows it.
    Truncate {
        /// The last position kept.
        after: Lsn,
    },
    /// \[EXTENSION\] Let the journal's records through `through` go
    /// (RULES.md D57, log retention). The journal then begins after it,
    /// whether or not it held every record through it.
    Retain {
        /// The last position let go.
        through: Lsn,
    },
    /// \[EXTENSION\] Write the protocol's own state (for VR, its view), and
    /// make it and the journal outputs before it durable, at once, before
    /// the next output.
    PersistState(Vec<u8>),
    /// Send `frame` to a replica.
    Send {
        /// The replica.
        to: ReplicaId,
        /// The frame, opaque to the transport.
        frame: Record,
    },
    /// Every record through this position is committed. It wakes the log's
    /// `sync(p)` for every `p` up to it.
    Committed(Lsn),
    /// Give the core's replay the records committed through this position
    /// that it has not applied.
    Deliver {
        /// The last position to apply.
        through: Lsn,
    },
    /// Whether the record this replica appended at `at`, in a service now
    /// ended, is kept by the log. It resolves a sync in doubt (RULES.md
    /// D25).
    Outcome {
        /// Its position.
        at: Lsn,
        /// Whether the log kept it. It is unknown if the position was let go,
        /// by a state transfer installed, before this replica could tell.
        kept: Option<bool>,
    },
    /// Serve as primary, or stop.
    Role(Role),
    /// Fetch a state transfer from a replica, because the log does not
    /// reach back far enough.
    FetchState {
        /// The replica to fetch it from.
        from: ReplicaId,
    },
    /// \[EXTENSION\] The record at `at`, persisted before, is a
    /// reconfiguration, `mark` [VRR §7]. The journal marks it
    /// (`Journal::mark`), so a replica made again knows it.
    Mark {
        /// The record's position.
        at: Lsn,
        /// The epoch it begins, and its members.
        mark: Mark,
    },
    /// \[EXTENSION\] The replicas of `Configuration` are to be reachable,
    /// linked by the transport as members are, though the epoch they are
    /// of is not entered. Told of it by one of them, this replica asks it
    /// for the state [VRR §7].
    Reach(Configuration),
    /// \[EXTENSION\] The replica is in `epoch`, of `configuration`. It is
    /// told as the replica opens, and at each reconfiguration committed. The
    /// transport links the members named (`Transport::reconfigure`).
    Epoch {
        /// The epoch.
        epoch: u64,
        /// Its members.
        configuration: Configuration,
    },
    /// \[EXTENSION\] The replica is removed. Its database is retired, to
    /// serve nothing more (`Standby::retire`).
    Retire,
    /// \[DESIGN\] Reads on the replica as primary are confirmed for `ticks`
    /// more ticks from this step, for ever if `u64::MAX`, and none for 0
    /// (RULES.md D1417). A quorum followed its view as recently as that
    /// allows. It is answered whenever it changes, and the driver of a
    /// primary refuses reads past it. A consensus that never answers one has its
    /// primary's reads served unconfirmed.
    Lease {
        /// The ticks from now.
        ticks: u64,
    },
    /// \[EXTENSION\] What became of the last `Input::HandOver` (RULES.md
    /// D1490), answered once for each.
    HandOver(HandOver),
    /// \[DESIGN\] The replica is made again and has not yet rejoined its
    /// group, so its database takes no login and serves no read (SQLSTATE
    /// 08T02) until a `Rejoined` it is told is met (RULES.md D4144) [VRR
    /// §4.3]. It is told as the replica opens.
    Rejoining,
    /// \[DESIGN\] The replica, made again, takes part in its group again,
    /// normal in a view whose log reaches `through` as it entered it. Every
    /// record the group committed before is within it, so its database
    /// serves again once it holds the log through it (RULES.md D4144,
    /// D4145). It is told again in each later view it enters, the latest
    /// waited for.
    Rejoined {
        /// The position the database must hold the log through.
        through: Lsn,
    },
    /// Report to the operator.
    Event(ReplicaEvent),
}

/// \[EXTENSION\] What a replica's journal held after a crash, from which
/// its consensus is made again.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Recovered {
    /// The last `PersistState` written, if any.
    pub state: Option<Vec<u8>>,
    /// The position before the first record kept. Those through it were
    /// let go (`Output::Retain`).
    pub first: Lsn,
    /// The records, from position `first + 1` on.
    pub records: Vec<Record>,
    /// \[EXTENSION\] The reconfigurations among them, by position, each
    /// the epoch it begins and its members (`Output::Mark`).
    pub marks: BTreeMap<Lsn, Mark>,
    /// \[EXTENSION\] Through where its database was given the records
    /// committed, as the journal last recorded it (`Journal::delivered`),
    /// no further than the records it holds, and 0 if it recorded none.
    pub delivered: Lsn,
}
