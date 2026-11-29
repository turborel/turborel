//! \[EXTENSION\] The consensus protocol, an extension point (RULES.md D57,
//! R-SAFE-3): a deterministic state machine that orders opaque records.
//! It does no I/O, reads no clock and starts no thread; its driver feeds it
//! [`Input`]s and carries out the [`Output`]s it answers with.

use std::collections::BTreeMap;

use turborel::error::SqlError;

use crate::{Configuration, Lsn, Mark, ReplicaEvent, ReplicaId, Role};

/// \[EXTENSION\] A consensus protocol, as a state machine.
///
/// Contract (checked for every implementation by the contract tests and the
/// simulator of `turborel-test-support`):
/// * **Deterministic.** `step` depends only on the state and the input:
///   two machines made alike and fed the same inputs answer the same
///   outputs.
/// * **Total.** `step` never panics, whatever the input: a frame malformed
///   or from no member is refused with an event, and changes nothing else.
/// * **Positions.** An `Append` taken answers `Assigned(n)` and then
///   `Persist { at: n, .. }` of the same record, `n` one past the last
///   position of the log; one refused answers an event and nothing else.
///   A record has the same position on every replica, and positions
///   follow order (the log contract clause of D57).
/// * **Commit.** `Committed(n)` is answered only while the replica serves
///   as primary, between `Role(Primary { .. })` and `Role(Backup)`, never
///   for a smaller `n` than before, and only once a quorum of replicas
///   holds every record through `n` durably. `Role(Primary { .. })` is
///   answered only once every record the replica's log holds is
///   committed, so it commits them all. A record appended in one
///   service and not committed in it is resolved by one `Outcome`, once
///   the replica knows whether the log keeps it.
/// * **Delivery.** `Deliver { through }` names records committed and
///   durable on this replica, which the driver gives the core's replay in
///   order; the records the replica appended itself as primary are never
///   delivered to it while it serves. The driver tells where its database
///   holds the log, as it is opened (`Opened`): from its files when the
///   replica starts, and again once deposed (`Role(Backup)`); delivery
///   then names only records after that position.
/// * **The journal.** The driver carries out the outputs in order. Each
///   `Persist`, `Truncate` and `Retain` changes its journal of records; `PersistState`
///   writes the protocol's own state, and makes it and every journal output
///   before it durable at once, before the next output is carried out.
///   Each `Persist`, once durable, is answered by one `Persisted(at)`, in
///   the order of the `Persist`s. After a crash the driver remakes the
///   machine from what its journal holds ([`Recovered`]).
/// * **Frames.** `Send` frames may be lost, delayed, duplicated or
///   reordered by the transport: the protocol sends again what it needs.
/// * **Reads.** A `Lease` told a primary lapses before any later view can
///   serve: no replica reads at a state a later view's primary changed
///   (RULES.md D1417).
pub trait Consensus: Send {
    /// Its name, as the operator sees it: `"vr"`.
    fn name(&self) -> &'static str;
    /// Takes one input, and adds to `out` what the driver is to do, in
    /// order.
    fn step(&mut self, input: Input, out: &mut Vec<Output>);
    /// \[EXTENSION\] Where it stands, in words, for diagnostics: a
    /// simulator's violation names it. Default: nothing.
    fn describe(&self) -> String {
        String::new()
    }
    /// \[EXTENSION\] Whether it is in a view change now, for a simulator
    /// that ends a program more often then. The default is never.
    fn changing_view(&self) -> bool {
        false
    }
    /// \[EXTENSION\] Why it can take no more input, if it cannot: a
    /// consensus served by a process that failed (RULES.md D273), whose
    /// step answered nothing. The driver reads it after each step and
    /// halts. Default: never, for a consensus in the database's process.
    fn failed(&self) -> Option<SqlError> {
        None
    }
}

/// \[EXTENSION\] What a driver tells a consensus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    /// The primary's database appended a record.
    Append(Vec<u8>),
    /// A frame arrived from another replica.
    Received {
        /// The replica the transport says sent it.
        from: ReplicaId,
        /// The frame, unread.
        frame: Vec<u8>,
    },
    /// The driver's timer: a tick, at an interval the protocol's options
    /// count in.
    Tick,
    /// The journal made the record at this position durable: one for each
    /// `Persist`, in their order.
    Persisted(Lsn),
    /// The core's replay applied the records through this position.
    Applied(Lsn),
    /// A state transfer installed an export whose database holds the log
    /// through `holds`, and whose checkpoint `records`, the exporter's log
    /// after `holds`, recover it: the log before `holds` is in the
    /// database's files, and `records` replace the log after it.
    Installed {
        /// The position the export's database holds the log through.
        holds: Lsn,
        /// The exporter's records after it, in order, with which its
        /// checkpoint is recovered.
        records: Vec<Vec<u8>>,
    },
    /// \[EXTENSION\] The database holds every record through this position
    /// in its files, and the driver keeps no more of the log before it than
    /// its retention says (RULES.md D57): the records through it may go.
    Retain(Lsn),
    /// \[EXTENSION\] The database, serving, asks for the group to be
    /// reconfigured to `configuration` [VRR §7]: `record`, the database's
    /// own record of it, is appended as the last of the epoch, marked, and
    /// no record after it until the next epoch's primary serves.
    Reconfigure {
        /// The database's record of the reconfiguration.
        record: Vec<u8>,
        /// The members of the next epoch.
        configuration: Configuration,
    },
    /// \[EXTENSION\] The core's database, opened from its files (as the
    /// replica starts, or again once deposed), holds the log through this
    /// position, every record of it committed: delivery resumes after it.
    Opened(Lsn),
}

/// \[EXTENSION\] What a consensus tells its driver to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Output {
    /// The position of the record just appended: what the log's `append`
    /// returns.
    Assigned(Lsn),
    /// Write `record` to the journal at `at`, the position after its last.
    Persist {
        /// Its position.
        at: Lsn,
        /// The record, opaque.
        record: Vec<u8>,
    },
    /// \[EXTENSION\] Remove the journal's records after `after`; it takes
    /// effect with the `PersistState` that follows it.
    Truncate {
        /// The last position kept.
        after: Lsn,
    },
    /// \[EXTENSION\] Let the journal's records through `through` go
    /// (RULES.md D57, log retention): the journal then begins after it,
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
        frame: Vec<u8>,
    },
    /// Every record through this position is committed: it wakes the log's
    /// `sync(p)` for every `p` up to it.
    Committed(Lsn),
    /// Give the core's replay the records committed through this position
    /// that it has not applied.
    Deliver {
        /// The last position to apply.
        through: Lsn,
    },
    /// Whether the record this replica appended at `at`, in a service now
    /// ended, is kept by the log: it resolves a sync in doubt (RULES.md
    /// D25).
    Outcome {
        /// Its position.
        at: Lsn,
        /// Whether the log kept it; unknown if the position was let go,
        /// by a state transfer installed, before this replica could tell.
        kept: Option<bool>,
    },
    /// Serve as primary, or stop.
    Role(Role),
    /// Fetch a state transfer from a replica: the log no longer reaches
    /// back far enough.
    FetchState {
        /// The replica to fetch it from.
        from: ReplicaId,
    },
    /// \[EXTENSION\] The record at `at`, persisted before, is a
    /// reconfiguration, `mark` [VRR §7]: the journal marks it
    /// (`Journal::mark`), so a replica made again knows it.
    Mark {
        /// The record's position.
        at: Lsn,
        /// The epoch it begins, and its members.
        mark: Mark,
    },
    /// \[EXTENSION\] The replicas of `Configuration` are to be reachable,
    /// linked by the transport as members are, though the epoch they are
    /// of is not entered: told of it by one of them, this replica asks it
    /// for the state [VRR §7].
    Reach(Configuration),
    /// \[EXTENSION\] The replica is in `epoch`, of `configuration`: as it
    /// opens, and at each reconfiguration committed; the transport links
    /// the members named (`Transport::reconfigure`).
    Epoch {
        /// The epoch.
        epoch: u64,
        /// Its members.
        configuration: Configuration,
    },
    /// \[EXTENSION\] The replica is removed: its database is retired, to
    /// serve nothing more (`Standby::retire`).
    Retire,
    /// \[DESIGN\] Reads on the replica as primary are confirmed for `ticks`
    /// more ticks from this step, every tick of `u64` for ever, and none
    /// for 0 (RULES.md D1417): a quorum followed its view as recently as
    /// that allows. Answered whenever it changes; the driver of a primary
    /// refuses reads past it. A consensus that never answers one has its
    /// primary's reads served unconfirmed.
    Lease {
        /// The ticks from now.
        ticks: u64,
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
    /// The position before the first record kept: those through it were
    /// let go (`Output::Retain`).
    pub first: Lsn,
    /// The records, from position `first + 1` on.
    pub records: Vec<Vec<u8>>,
    /// \[EXTENSION\] The reconfigurations among them, by position: each
    /// the epoch it begins and its members (`Output::Mark`).
    pub marks: BTreeMap<Lsn, Mark>,
    /// \[EXTENSION\] Through where its database was given the records
    /// committed, as the journal last recorded it (`Journal::delivered`),
    /// no further than the records it holds: 0 if it recorded none.
    pub delivered: Lsn,
}
