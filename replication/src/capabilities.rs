//! \[DESIGN\] What the links between members can carry, and the tags of
//! their frames (RULES.md D1680, D1681). Each link begins with a hello
//! and an offer of the capabilities of its member's build, and the other
//! end answers with its own, each speaking the set both have
//! (`turborel-server`'s `replication/net/hello.rs`). A frame that needs a capability goes only
//! over a link whose both ends have it. A member of a build without one is
//! spoken to without it, and never dropped for the lack.
//!
//! This module is the one registry of the frames' first bytes. A frame of
//! the group's link (TBREPL) is told by its first byte, its tag, and a
//! message of a part's link (TBPART) by its first byte too, its kind, as
//! is a message of a service link (TBSERV, RULES.md D3102) and of a range
//! link (TBSPAN, RULES.md D3788). A new
//! tag or kind is taken here and nowhere else, with the capability it
//! needs if any, so no two ever meet. A capability is a bit of a u64, taken
//! here once and never given to another, so a later build adds one by a
//! line of `KNOWN` and the frames that need it.
//!
//! A member of a build before offers sends a hello and then its frames,
//! and is taken to offer nothing and to be of the one group. A member that
//! offers to one so noted waits a while for the answer that never comes,
//! and then speaks nothing to it.
//!
//! An empty frame is a heartbeat (RULES.md D1621), which needs
//! `HEARTBEATS`, since a member without it would drop a link that sends
//! none for silence.

/// \[DESIGN\] A capability of a link, by the bit it takes in a hello's
/// set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capability {
    /// Its bit, 0 to 63.
    pub bit: u8,
    /// What it is called, as the operator sees it.
    pub name: &'static str,
}

/// \[DESIGN\] ASKCHANGE and CHANGEANSWER, the asking before a view change
/// (RULES.md D1620).
pub const ASKED_CHANGES: Capability = Capability { bit: 0, name: "asked view changes" };
/// \[DESIGN\] Empty frames both ways on the group's link, and a link
/// silent for `SILENT_TICKS` dropped (RULES.md D1621).
pub const HEARTBEATS: Capability = Capability { bit: 1, name: "heartbeats" };
/// \[DESIGN\] A follower's ask for a run of an index's whole structure
/// (RULES.md D1584).
pub const WHOLE_RUNS: Capability = Capability { bit: 2, name: "whole runs" };

/// \[DESIGN\] An offer as a link's first frame and an answer to it
/// (RULES.md D1680). A member whose link lacks it, of a build before
/// offers, is never sent an offer on a part's link, which would refuse it.
pub const OFFERS: Capability = Capability { bit: 3, name: "offers" };
/// \[DESIGN\] A member's ask that the primary log the owner recovery
/// staged in its directory (RULES.md D2913).
pub const OWNER_RECOVERIES: Capability = Capability { bit: 4, name: "owner recoveries" };

/// \[DESIGN\] A frame longer than a piece written as several pieces, which
/// the reader takes whole, so a message of any size crosses (RULES.md
/// D3304). A link without it withholds a frame longer than one piece, as
/// a reader of a build before it refuses one.
pub const FRAGMENTS: Capability = Capability { bit: 5, name: "fragments" };
/// \[DESIGN\] A fetcher's ask that the member it fetches from take a
/// checkpoint before its next export, as the state served ended before
/// the fetcher's journal begins (RULES.md D3805).
pub const ASKED_CHECKPOINTS: Capability = Capability { bit: 6, name: "asked checkpoints" };

/// \[DESIGN\] Every capability this build has, each once, in the order of
/// their bits.
pub const KNOWN: [Capability; 7] = [ASKED_CHANGES, HEARTBEATS, WHOLE_RUNS, OFFERS, OWNER_RECOVERIES, FRAGMENTS, ASKED_CHECKPOINTS];

/// \[DESIGN\] The first bytes of the group link's frames. The consensus's
/// messages take 1 up, in \[VRR\]'s order, and the driver's own frames
/// take 0xF0 up, so neither meets the other as either grows.
pub mod tags {
    /// PREPARE.
    pub const PREPARE: u8 = 1;
    /// PREPAREOK.
    pub const PREPARE_OK: u8 = 2;
    /// COMMIT.
    pub const COMMIT: u8 = 3;
    /// STARTVIEWCHANGE.
    pub const START_VIEW_CHANGE: u8 = 4;
    /// DOVIEWCHANGE.
    pub const DO_VIEW_CHANGE: u8 = 5;
    /// STARTVIEW.
    pub const START_VIEW: u8 = 6;
    /// GETSTATE.
    pub const GET_STATE: u8 = 7;
    /// NEWSTATE.
    pub const NEW_STATE: u8 = 8;
    /// \[EXTENSION\] NEEDSTATE (RULES.md D57).
    pub const NEED_STATE: u8 = 9;
    /// RECOVERY.
    pub const RECOVERY: u8 = 10;
    /// RECOVERYRESPONSE.
    pub const RECOVERY_RESPONSE: u8 = 11;
    /// EPOCHSTARTED.
    pub const EPOCH_STARTED: u8 = 12;
    /// \[DESIGN\] ASKCHANGE (RULES.md D1620).
    pub const ASK_CHANGE: u8 = 13;
    /// \[DESIGN\] CHANGEANSWER (RULES.md D1620).
    pub const CHANGE_ANSWER: u8 = 14;
    /// \[DESIGN\] A follower's ask for a run of an index's whole structure,
    /// which its node answers and never hands the consensus (RULES.md
    /// D1584).
    pub const WHOLE_WANTED: u8 = 15;
    /// \[EXTENSION\] A state transfer's request.
    pub const REQUEST: u8 = 0xF0;
    /// \[EXTENSION\] A state transfer's answer.
    pub const ANSWER: u8 = 0xF1;
    /// \[DESIGN\] A member's report of its room (RULES.md D1483).
    pub const ROOM: u8 = 0xF2;
    /// \[DESIGN\] A link's offer of its member's capabilities and group,
    /// its first frame, and the answer to it, never handed the driver
    /// (RULES.md D1680). A member of a build before offers takes it as a
    /// frame of no message and refuses it, an event told and nothing else.
    pub const OFFER: u8 = 0xF3;
    /// \[DESIGN\] A member's ask that the primary log the owner recovery
    /// staged in its directory, which its node answers and never hands the
    /// consensus (RULES.md D2913).
    pub const OWNER_RECOVERY: u8 = 0xF4;
    /// \[DESIGN\] A fetcher's ask that the member it fetches from take a
    /// checkpoint before its next export (RULES.md D3805).
    pub const CHECKPOINT_WANTED: u8 = 0xF5;
}

/// \[DESIGN\] The tags of the group link's frames that a newer frame of the
/// same tag, between the same two members, makes useless (RULES.md D3303).
/// A link's queue and a driver's inbox hold the newest of each, the older
/// removed as the newer is put at the end, so it keeps its order after
/// what came before it. Each is here for a reason of its own.
///
/// * COMMIT. A primary's next is of the same or a later view, its
///   commit-number no less and its beat later, and it is sent at every
///   heartbeat [VRR §4.1 step 6].
/// * STARTVIEWCHANGE, ASKCHANGE. A member's next is for the same or a
///   later view [VRR §4.2 step 1], and one for an earlier view is
///   ignored by a member past it.
/// * DOVIEWCHANGE, STARTVIEW. To one member, the next is of the same or a
///   later view, and carries the sender's log as it is then [VRR §4.2
///   steps 2 and 3]. Each is sent again at every heartbeat while the view
///   change waits, so these are the frames that piled up whole windows.
/// * CHANGEANSWER. A member's next answer to the same asker tells its state
///   as it is now.
/// * GETSTATE, NEEDSTATE, NEWSTATE. The asker waits on its latest ask, and
///   takes only the answer to it [VRR §5.2].
/// * RECOVERY, RECOVERYRESPONSE. A recovering member takes only answers to
///   its latest nonce [VRR §4.3].
/// * EPOCHSTARTED. A member's next is of the same or a later epoch, its
///   commit-number no less [VRR §7].
/// * REQUEST, ANSWER. A fetcher asks one request at a time, and asks it
///   again if late, so it waits on the answer to its latest only.
/// * ROOM. A member's next report tells its room as it is now.
///
/// PREPARE is never replaced, as each carries another position. Nor is
/// PREPAREOK, since one answering a PREPARE echoes no beat, and would
/// replace one echoing a COMMIT's, which a primary's reads wait on
/// (RULES.md D1417). Nor is WHOLEWANTED, as asks for different runs may
/// wait at once, nor OWNERRECOVERY, nor CHECKPOINTWANTED, nor OFFER, which
/// no queue holds.
pub const REPLACEABLE: [u8; 15] = [
    tags::COMMIT,
    tags::START_VIEW_CHANGE,
    tags::DO_VIEW_CHANGE,
    tags::START_VIEW,
    tags::GET_STATE,
    tags::NEW_STATE,
    tags::NEED_STATE,
    tags::RECOVERY,
    tags::RECOVERY_RESPONSE,
    tags::EPOCH_STARTED,
    tags::ASK_CHANGE,
    tags::CHANGE_ANSWER,
    tags::REQUEST,
    tags::ANSWER,
    tags::ROOM,
];

/// \[DESIGN\] The tag of `frame` if a newer frame of it makes it useless
/// (`REPLACEABLE`, RULES.md D3303), and none for any other frame, a
/// heartbeat among them.
pub fn replaceable(frame: &[u8]) -> Option<u8> {
    frame.first().copied().filter(|tag| REPLACEABLE.contains(tag))
}

/// \[EXTENSION\] The first bytes of a service link's frames (TBSERV,
/// RULES.md D3102), requests from 1 up and answers from 0x81 up.
pub mod service {
    /// What a node holds of a group.
    pub const STATUS: u8 = 1;
    /// Make a group new.
    pub const CREATE: u8 = 2;
    /// Claim a group's log for a writer.
    pub const CLAIM: u8 = 3;
    /// Append records.
    pub const APPEND: u8 = 4;
    /// Wait for a position committed.
    pub const SYNC: u8 = 5;
    /// Read committed records.
    pub const READ: u8 = 6;
    /// The floor below which records may go.
    pub const FLOOR: u8 = 7;
    /// Pin a checkpoint.
    pub const PIN: u8 = 8;
    /// Let a pin go.
    pub const UNPIN: u8 = 9;
    /// Read an object's bytes.
    pub const GET: u8 = 10;
    /// List objects.
    pub const LIST: u8 = 11;
    /// An object's size.
    pub const SIZE: u8 = 12;
    /// Make a group new, its log beginning past a position (RULES.md D3601).
    pub const CREATE_AT: u8 = 13;
    /// Drop a group, its member and its files (RULES.md D3603).
    pub const DROP: u8 = 14;
    /// A follower taking parts, for a while (RULES.md D3740).
    pub const FOLLOW: u8 = 15;
    /// The followers heard lately, asked by the writer (RULES.md D3741).
    pub const FOLLOWERS: u8 = 16;
    /// Make a range a copy of another as of a point (RULES.md D3730).
    pub const COPY: u8 = 17;
    /// Restore a range in place as of a point (RULES.md D3750).
    pub const RESTORE: u8 = 18;
    /// A page node's claim of a range whose restore was ordered (RULES.md
    /// D3750).
    pub const ORDERED: u8 = 19;
    /// Done.
    pub const DONE: u8 = 0x81;
    /// A group's status.
    pub const STATUS_IS: u8 = 0x82;
    /// A claim taken.
    pub const CLAIMED: u8 = 0x83;
    /// Positions appended.
    pub const APPENDED: u8 = 0x84;
    /// A position committed.
    pub const SYNCED: u8 = 0x85;
    /// Records read.
    pub const RECORDS: u8 = 0x86;
    /// A checkpoint pinned.
    pub const PINNED: u8 = 0x87;
    /// An object's bytes.
    pub const BYTES: u8 = 0x88;
    /// Objects' names.
    pub const NAMES: u8 = 0x89;
    /// An object's size.
    pub const SIZE_IS: u8 = 0x8A;
    /// A refusal.
    pub const REFUSED: u8 = 0x8B;
    /// How long since the writer was heard (RULES.md D3742).
    pub const HEARD: u8 = 0x8C;
    /// A copy of a range made (RULES.md D3730).
    pub const COPIED: u8 = 0x8D;
}

/// \[DESIGN\] A first byte of a link's frames, what it is called, and the
/// capability it needs, if any.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tag {
    /// The first byte.
    pub tag: u8,
    /// What its frame is called.
    pub name: &'static str,
    /// The capability both ends need for it to be sent.
    pub needs: Option<Capability>,
}

/// A tag that needs no capability.
const fn base(tag: u8, name: &'static str) -> Tag {
    Tag { tag, name, needs: None }
}

/// A tag that needs `needs`.
const fn gated(tag: u8, name: &'static str, needs: Capability) -> Tag {
    Tag { tag, name, needs: Some(needs) }
}

/// \[DESIGN\] Every tag of the group's link (TBREPL), each once.
pub const LINK_TAGS: [Tag; 21] = [
    base(tags::PREPARE, "PREPARE"),
    base(tags::PREPARE_OK, "PREPAREOK"),
    base(tags::COMMIT, "COMMIT"),
    base(tags::START_VIEW_CHANGE, "STARTVIEWCHANGE"),
    base(tags::DO_VIEW_CHANGE, "DOVIEWCHANGE"),
    base(tags::START_VIEW, "STARTVIEW"),
    base(tags::GET_STATE, "GETSTATE"),
    base(tags::NEW_STATE, "NEWSTATE"),
    base(tags::NEED_STATE, "NEEDSTATE"),
    base(tags::RECOVERY, "RECOVERY"),
    base(tags::RECOVERY_RESPONSE, "RECOVERYRESPONSE"),
    base(tags::EPOCH_STARTED, "EPOCHSTARTED"),
    gated(tags::ASK_CHANGE, "ASKCHANGE", ASKED_CHANGES),
    gated(tags::CHANGE_ANSWER, "CHANGEANSWER", ASKED_CHANGES),
    gated(tags::WHOLE_WANTED, "WHOLEWANTED", WHOLE_RUNS),
    base(tags::REQUEST, "REQUEST"),
    base(tags::ANSWER, "ANSWER"),
    base(tags::ROOM, "ROOM"),
    base(tags::OFFER, "OFFER"),
    gated(tags::OWNER_RECOVERY, "OWNERRECOVERY", OWNER_RECOVERIES),
    gated(tags::CHECKPOINT_WANTED, "CHECKPOINTWANTED", ASKED_CHECKPOINTS),
];

/// \[DESIGN\] Every kind of a part's messages (TBPART), each once, as
/// `turborel::parts::wire` writes them. None needs a capability yet.
pub const PART_KINDS: [Tag; 7] = [
    base(turborel::parts::wire::OPEN, "OPEN"),
    base(turborel::parts::wire::RELEASE, "RELEASE"),
    base(turborel::parts::wire::OPENED, "OPENED"),
    base(turborel::parts::wire::DECLINED, "DECLINED"),
    base(turborel::parts::wire::STARTED, "STARTED"),
    base(turborel::parts::wire::ROWS, "ROWS"),
    base(turborel::parts::wire::DONE, "DONE"),
];

/// \[EXTENSION\] Every kind of a range link's messages (TBSPAN), each
/// once, as `turborel::span::wire` writes them (RULES.md D3788). None
/// needs a capability.
pub const SPAN_KINDS: [Tag; 28] = [
    base(turborel::span::wire::OPEN, "OPEN"),
    base(turborel::span::wire::SCAN, "SCAN"),
    base(turborel::span::wire::GET, "GET"),
    base(turborel::span::wire::WRITE, "WRITE"),
    base(turborel::span::wire::MARK, "MARK"),
    base(turborel::span::wire::UNDO, "UNDO"),
    base(turborel::span::wire::PREPARE, "PREPARE"),
    base(turborel::span::wire::COMMIT, "COMMIT"),
    base(turborel::span::wire::ABORT, "ABORT"),
    base(turborel::span::wire::FETCH, "FETCH"),
    base(turborel::span::wire::SAVEPOINTS, "SAVEPOINTS"),
    base(turborel::span::wire::ROLLBACK_TO, "ROLLBACK TO"),
    base(turborel::span::wire::OUTCOME, "OUTCOME"),
    base(turborel::span::wire::DEFINE, "DEFINE"),
    base(turborel::span::wire::HAND, "HAND"),
    base(turborel::span::wire::MATCH, "MATCH"),
    base(turborel::span::wire::NEXT, "NEXT"),
    base(turborel::span::wire::OPENED, "OPENED"),
    base(turborel::span::wire::ROWS, "ROWS"),
    base(turborel::span::wire::DONE, "DONE"),
    base(turborel::span::wire::PREPARED, "PREPARED"),
    base(turborel::span::wire::FAILED, "FAILED"),
    base(turborel::span::wire::AWAY, "AWAY"),
    base(turborel::span::wire::DECIDED, "DECIDED"),
    base(turborel::span::wire::DEFINED, "DEFINED"),
    base(turborel::span::wire::HANDED, "HANDED"),
    base(turborel::span::wire::ASK_PREPARED, "PREPARED?"),
    base(turborel::span::wire::REFUSED, "REFUSED"),
];

/// \[EXTENSION\] Every kind of a service link's frames (TBSERV), each
/// once. None needs a capability.
pub const SERVICE_KINDS: [Tag; 32] = [
    base(service::STATUS, "STATUS"),
    base(service::CREATE, "CREATE"),
    base(service::CLAIM, "CLAIM"),
    base(service::APPEND, "APPEND"),
    base(service::SYNC, "SYNC"),
    base(service::READ, "READ"),
    base(service::FLOOR, "FLOOR"),
    base(service::PIN, "PIN"),
    base(service::UNPIN, "UNPIN"),
    base(service::GET, "GET"),
    base(service::LIST, "LIST"),
    base(service::SIZE, "SIZE"),
    base(service::CREATE_AT, "CREATEAT"),
    base(service::DROP, "DROP"),
    base(service::FOLLOW, "FOLLOW"),
    base(service::FOLLOWERS, "FOLLOWERS"),
    base(service::COPY, "COPY"),
    base(service::RESTORE, "RESTORE"),
    base(service::ORDERED, "ORDERED"),
    base(service::DONE, "DONE"),
    base(service::STATUS_IS, "STATUSIS"),
    base(service::CLAIMED, "CLAIMED"),
    base(service::APPENDED, "APPENDED"),
    base(service::SYNCED, "SYNCED"),
    base(service::RECORDS, "RECORDS"),
    base(service::PINNED, "PINNED"),
    base(service::BYTES, "BYTES"),
    base(service::NAMES, "NAMES"),
    base(service::SIZE_IS, "SIZEIS"),
    base(service::REFUSED, "REFUSED"),
    base(service::HEARD, "HEARD"),
    base(service::COPIED, "COPIED"),
];

/// \[DESIGN\] A set of capabilities, as a hello carries it, a bit each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Capabilities(u64);

impl Capabilities {
    /// None, as a member of a build that has none speaks.
    pub const NONE: Capabilities = Capabilities(0);

    /// \[DESIGN\] Every capability this build has, which its links offer.
    pub fn built() -> Capabilities {
        KNOWN.iter().fold(Capabilities::NONE, |set, &c| set.with(c))
    }

    /// The set a hello names by `bits`. A bit this build does not know is
    /// kept, so the set both have, taken against this build's, drops it.
    pub fn from_bits(bits: u64) -> Capabilities {
        Capabilities(bits)
    }

    /// Its bits, as a hello carries them.
    pub fn bits(self) -> u64 {
        self.0
    }

    /// The set with `capability` added.
    #[must_use]
    pub fn with(self, capability: Capability) -> Capabilities {
        Capabilities(self.0 | bit_of(capability))
    }

    /// The set without `capability`.
    #[must_use]
    pub fn without(self, capability: Capability) -> Capabilities {
        Capabilities(self.0 & !bit_of(capability))
    }

    /// Whether it has `capability`.
    pub fn has(self, capability: Capability) -> bool {
        self.0 & bit_of(capability) != 0
    }

    /// \[DESIGN\] The capabilities both it and `other` have, which a link
    /// between their members speaks (RULES.md D1680).
    #[must_use]
    pub fn both(self, other: Capabilities) -> Capabilities {
        Capabilities(self.0 & other.0)
    }

    /// \[DESIGN\] Whether a link speaking this set may carry `frame` of
    /// the group's link (RULES.md D1681). A frame that needs a capability
    /// the set lacks is withheld. One of a tag no entry names needs none,
    /// as a plug-in consensus's frames are its own.
    pub fn carries(self, frame: &[u8]) -> bool {
        self.carries_of(&LINK_TAGS, frame)
    }

    /// \[DESIGN\] Whether a part's link speaking this set may carry
    /// `message` (RULES.md D1681), by `PART_KINDS`. An empty message is a
    /// part's heartbeat, which every part's link has had (D1519).
    pub fn carries_part(self, message: &[u8]) -> bool {
        message.is_empty() || self.carries_of(&PART_KINDS, message)
    }

    /// \[EXTENSION\] Whether a range link speaking this set may carry
    /// `message` (RULES.md D3788), by `SPAN_KINDS`. An empty message is a
    /// heartbeat, which every range link has.
    pub fn carries_span(self, message: &[u8]) -> bool {
        message.is_empty() || self.carries_of(&SPAN_KINDS, message)
    }

    /// Whether a link speaking this set may carry `frame`, whose first
    /// byte is one of `table`'s.
    fn carries_of(self, table: &[Tag], frame: &[u8]) -> bool {
        needed(table, frame).is_none_or(|c| self.has(c))
    }

    /// The names of its capabilities this build knows, for an operator.
    pub fn names(self) -> Vec<&'static str> {
        KNOWN.iter().filter(|&&c| self.has(c)).map(|c| c.name).collect()
    }
}

/// The bit of `capability` in a set. One past 63 takes no bit, so it is
/// never had.
fn bit_of(capability: Capability) -> u64 {
    1_u64.checked_shl(u32::from(capability.bit)).unwrap_or(0)
}

/// The capability `frame` needs among `table`'s tags. An empty frame is a
/// heartbeat.
pub fn needed(table: &[Tag], frame: &[u8]) -> Option<Capability> {
    match frame.first() {
        None => Some(HEARTBEATS),
        Some(&tag) => needs_of(table, tag),
    }
}

/// The capability `tag` needs among `table`'s.
fn needs_of(table: &[Tag], tag: u8) -> Option<Capability> {
    table.iter().find(|t| t.tag == tag).and_then(|t| t.needs)
}

#[cfg(test)]
mod tests;
