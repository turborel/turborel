//! \[EXTENSION\] The messages of a service link (RULES.md D3102). A node
//! asks a log node or a page node by a request, and is answered by one
//! answer, each a frame of the link whose first byte is its kind, taken in
//! `capabilities.rs`. Integers are little-endian, and strings and byte
//! strings are their length and then their bytes (`turborel::bytes`).
//!
//! ```text
//! STATUS  group                    CREATE  group
//! CLAIM   group nonce address link APPEND  group epoch nonce count (record)*
//! SYNC    group through            READ    group from most
//! FLOOR   group through            PIN     group holder
//! UNPIN   group holder             GET     group name offset most
//! LIST    group prefix             SIZE    group name
//! CREATEAT group base              DROP    group
//! FOLLOW  group holder address     FOLLOWERS group nonce
//! COPY    group to point           RESTORE group point order
//! ORDERED group order
//! ```
//!
//! RESTORE is answered as COPY is, by COPIED. Its order is the secret the
//! compute node's own claim was made of, and ORDERED, the page node's
//! claim of the range so ordered, carries it to the log nodes, which take
//! the claim only as it matches the claim in force, and answer it as CLAIM
//! (RULES.md D3750). A point of COPY and RESTORE
//! is its kind and then its value: 0 the log's end, 1 a
//! position (u64), 2 a time (i64, microseconds from 1970) or 3 a restore
//! point's name (string).
//!
//! A refusal says why, as a kind of its own and words for the operator,
//! with the member the node takes for the group's primary, if it knows
//! one, so a client asks there next.

use turborel::bytes::{Put, Reader};
use turborel::error::Result;

use crate::Lsn;
use crate::capabilities::service as kinds;

mod points;
mod records;
mod told;

pub use points::{Copied, CopyPoint};
use points::{point, put_point};
use records::{put_records, read_records, records};
use told::{put_refusal, put_status, refusal, status};

/// What a message is called in errors.
const WHAT: &str = "a service link's message";

/// \[EXTENSION\] A request of a service link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    /// What the node holds of `group`.
    Status {
        /// The group.
        group: u64,
    },
    /// Make `group` new, at a log node that never held it.
    Create {
        /// The group.
        group: u64,
    },
    /// Claim `group`'s log for a writer, fencing every earlier one.
    Claim {
        /// The group.
        group: u64,
        /// The writer's own number, new at each start.
        nonce: u64,
        /// Where the writer takes clients, for the others to find it.
        address: String,
        /// \[EXTENSION\] Where the writer takes the range links of the
        /// other writers of its spanning database, empty if it takes none
        /// (RULES.md D3788).
        link: String,
    },
    /// Append `records` to `group`'s log, as the writer `nonce` holding
    /// the claim `epoch`.
    Append {
        /// The group.
        group: u64,
        /// The claim the writer holds.
        epoch: u64,
        /// The writer's nonce, as its claim names it, so a claim at the
        /// same position of another writer is not taken for its own.
        nonce: u64,
        /// The records, in order.
        records: Vec<Vec<u8>>,
    },
    /// Answer once `group`'s log is committed through `through`, appended
    /// in view `view`. A primary of another view refuses it, as the record
    /// may have been replaced (RULES.md D3102).
    Sync {
        /// The group.
        group: u64,
        /// The position.
        through: Lsn,
        /// The view the record was appended in.
        view: u64,
    },
    /// The records of `group`'s log committed from `from`, of about `most`
    /// bytes.
    Read {
        /// The group.
        group: u64,
        /// The first position.
        from: Lsn,
        /// About the most bytes of records answered.
        most: u32,
    },
    /// The records of `group` before `through` are held elsewhere, in a
    /// page node's checkpoint, and may go.
    Floor {
        /// The group.
        group: u64,
        /// The position.
        through: Lsn,
    },
    /// Keep `group`'s newest checkpoint for `holder`, and name it.
    Pin {
        /// The group.
        group: u64,
        /// Who holds it, a compute node's nonce.
        holder: u64,
    },
    /// Let go what `holder` held of `group`.
    Unpin {
        /// The group.
        group: u64,
        /// Who held it.
        holder: u64,
    },
    /// Up to `most` bytes of object `name` of `group`'s store from
    /// `offset`.
    Get {
        /// The group.
        group: u64,
        /// The object.
        name: String,
        /// Where to begin.
        offset: u64,
        /// The most bytes.
        most: u32,
    },
    /// The objects of `group`'s store beginning with `prefix`.
    List {
        /// The group.
        group: u64,
        /// The prefix.
        prefix: String,
    },
    /// The bytes object `name` of `group`'s store holds.
    Size {
        /// The group.
        group: u64,
        /// The object.
        name: String,
    },
    /// Make `group` new, as `Create` does, its log beginning after
    /// `base`, as though the records through it were let go, so its first
    /// record takes the position after (RULES.md D3601).
    CreateAt {
        /// The group.
        group: u64,
        /// The position its log begins after.
        base: Lsn,
    },
    /// Drop `group`: the node stops its member and removes its files, and
    /// answers done if it holds none (RULES.md D3603).
    Drop {
        /// The group.
        group: u64,
    },
    /// The follower `holder` takes parts of `group`'s queries at
    /// `address`, for a while; answered HEARD (RULES.md D3740, D3742).
    Follow {
        /// The group.
        group: u64,
        /// The follower's own number, new at each start.
        holder: u64,
        /// Where it takes a part's links.
        address: String,
    },
    /// The followers of `group` heard lately, asked by the writer `nonce`,
    /// which the asking tells is alive (RULES.md D3741, D3742).
    Followers {
        /// The group.
        group: u64,
        /// The writer's nonce, as its claim names it.
        nonce: u64,
    },
    /// Make range `to` a copy of range `group` as of `point`, its own group
    /// on the log nodes and its pages shared with `group`'s in the page
    /// node's store, which keeps it (RULES.md D3730).
    Copy {
        /// The range copied.
        group: u64,
        /// The range the copy is made as.
        to: u64,
        /// The point it is a copy as of.
        point: CopyPoint,
    },
    /// Restore range `group` in place as of `point`, the compute node
    /// writing it having fenced itself by a claim made of `order`, which
    /// the page node keeping it then claims by (RULES.md D3750). It is
    /// answered by `Copied`.
    Restore {
        /// The range restored.
        group: u64,
        /// The point it is restored as of.
        point: CopyPoint,
        /// The order's secret.
        order: Vec<u8>,
    },
    /// Claim range `group` with no address, as a restore its compute node
    /// ordered by a claim made of `order` (RULES.md D3750). It is answered
    /// as CLAIM is.
    Ordered {
        /// The range claimed.
        group: u64,
        /// The order's secret.
        order: Vec<u8>,
    },
}

/// \[EXTENSION\] What a node of the log service holds of a group.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    /// Whether it holds the group at all.
    pub known: bool,
    /// Whether it serves as the group's primary.
    pub serving: bool,
    /// Through where it knows the log committed.
    pub committed: Lsn,
    /// The claim in force, its epoch, and where its writer takes clients.
    pub epoch: u64,
    /// Where the writer of the claim takes clients.
    pub leader: String,
    /// \[EXTENSION\] Where the writer of the claim takes range links,
    /// empty if it takes none (RULES.md D3788).
    pub link: String,
    /// The nonce of the claim's writer, so a writer knows a claim of its
    /// own whose answer it never had.
    pub nonce: u64,
    /// The floor told it, below which records may go.
    pub floor: Lsn,
}

/// \[EXTENSION\] A checkpoint pinned for a compute node (RULES.md D3106).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pinned {
    /// The number of the store manifest that names its files.
    pub manifest: u64,
    /// The position its recovery begins at.
    pub start: Lsn,
    /// The position it holds the log through.
    pub through: Lsn,
}

/// \[EXTENSION\] Why a request was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// The node serves as no primary of the group, and takes this member
    /// for its primary, if it knows one.
    NotPrimary(Option<u32>),
    /// The writer's claim was taken by a later one, of this epoch.
    Fenced(u64),
    /// The writer's claim of this epoch is not committed yet, so it
    /// appends nothing until it is (RULES.md D3101).
    Unsettled(u64),
    /// The node holds no such group.
    NoGroup,
    /// It failed, saying why.
    Failed(String),
    /// The node's STORAGE.MAX_BYTES leaves no room for the records, so the
    /// group took none of them, saying why (RULES.md D3425).
    Full(String),
    /// The certificate of the node asking, or of the node asked, binds it
    /// to other ranges than the request's group, saying which (RULES.md
    /// D3590).
    Unbound(String),
}

/// \[EXTENSION\] An answer of a service link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// Done, with nothing to tell.
    Done,
    /// What the node holds of the group.
    Status(Status),
    /// The claim taken, the position of its record its epoch.
    Claimed {
        /// The view of the primary that appended it, as a sync names.
        view: u64,
        /// Its record's position, the claim's epoch.
        at: Lsn,
    },
    /// The positions the records appended took, in order, in a view.
    Appended {
        /// The view of the primary that appended them.
        view: u64,
        /// Their positions.
        positions: Vec<Lsn>,
    },
    /// Through where the log is committed now, at least the position asked.
    Synced(Lsn),
    /// The records read, each its position and bytes, and through where
    /// the log is committed.
    Records {
        /// Through where the log is committed.
        committed: Lsn,
        /// The records, in order.
        records: Vec<(Lsn, Vec<u8>)>,
    },
    /// The checkpoint pinned.
    Pinned(Pinned),
    /// An object's bytes.
    Bytes(Vec<u8>),
    /// Objects' names, sorted.
    Names(Vec<String>),
    /// An object's size.
    Size(u64),
    /// The milliseconds since the writer of the claim in force was last
    /// heard, as the primary answering knows (RULES.md D3742).
    Heard(u64),
    /// A copy of a range made (RULES.md D3730).
    Copied(Copied),
    /// Refused.
    Refused(Refusal),
}

impl Request {
    /// The group it is of.
    pub fn group(&self) -> u64 {
        match self {
            Request::Status { group }
            | Request::Create { group }
            | Request::Claim { group, .. }
            | Request::Append { group, .. }
            | Request::Sync { group, .. }
            | Request::Read { group, .. }
            | Request::Floor { group, .. }
            | Request::Pin { group, .. }
            | Request::Unpin { group, .. }
            | Request::Get { group, .. }
            | Request::List { group, .. }
            | Request::Size { group, .. }
            | Request::CreateAt { group, .. }
            | Request::Drop { group }
            | Request::Follow { group, .. }
            | Request::Followers { group, .. }
            | Request::Copy { group, .. }
            | Request::Restore { group, .. }
            | Request::Ordered { group, .. } => *group,
        }
    }

    /// The groups it acts on: its own, and the range a copy is made as.
    pub fn groups(&self) -> Vec<u64> {
        match self {
            Request::Copy { group, to, .. } => vec![*group, *to],
            Request::Status { .. }
            | Request::Create { .. }
            | Request::Claim { .. }
            | Request::Append { .. }
            | Request::Sync { .. }
            | Request::Read { .. }
            | Request::Floor { .. }
            | Request::Pin { .. }
            | Request::Unpin { .. }
            | Request::Get { .. }
            | Request::List { .. }
            | Request::Size { .. }
            | Request::CreateAt { .. }
            | Request::Drop { .. }
            | Request::Follow { .. }
            | Request::Followers { .. }
            | Request::Restore { .. }
            | Request::Ordered { .. } => vec![self.group()],
        }
    }

    /// Its frame.
    ///
    /// # Errors
    ///
    /// SQLCODE -900 if a record is longer than a frame holds.
    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut out = vec![self.kind()];
        out.put_u64(self.group());
        match self {
            Request::Status { .. } | Request::Create { .. } | Request::Drop { .. } => {}
            Request::CreateAt { base, .. } => out.put_u64(base.0),
            Request::Claim { nonce, address, link, .. } => {
                out.put_u64(*nonce);
                out.put_str(address);
                out.put_str(link);
            }
            Request::Append { epoch, nonce, records, .. } => {
                out.put_u64(*epoch);
                out.put_u64(*nonce);
                out.put_u32(turborel::bytes::count_of(records.len()));
                for record in records {
                    out.put_counted(record)?;
                }
            }
            Request::Sync { through, view, .. } => {
                out.put_u64(through.0);
                out.put_u64(*view);
            }
            Request::Floor { through: at, .. } => out.put_u64(at.0),
            Request::Read { from, most, .. } => {
                out.put_u64(from.0);
                out.put_u32(*most);
            }
            Request::Pin { holder, .. } | Request::Unpin { holder, .. } | Request::Followers { nonce: holder, .. } => out.put_u64(*holder),
            Request::Follow { holder, address, .. } => {
                out.put_u64(*holder);
                out.put_str(address);
            }
            Request::Get { name, offset, most, .. } => {
                out.put_str(name);
                out.put_u64(*offset);
                out.put_u32(*most);
            }
            Request::List { prefix: text, .. } | Request::Size { name: text, .. } => out.put_str(text),
            Request::Copy { to, point, .. } => {
                out.put_u64(*to);
                put_point(&mut out, point);
            }
            Request::Restore { point, order, .. } => {
                put_point(&mut out, point);
                out.put_counted(order)?;
            }
            Request::Ordered { order, .. } => out.put_counted(order)?,
        }
        Ok(out)
    }

    /// Its kind, the frame's first byte.
    fn kind(&self) -> u8 {
        match self {
            Request::Status { .. } => kinds::STATUS,
            Request::Create { .. } => kinds::CREATE,
            Request::Claim { .. } => kinds::CLAIM,
            Request::Append { .. } => kinds::APPEND,
            Request::Sync { .. } => kinds::SYNC,
            Request::Read { .. } => kinds::READ,
            Request::Floor { .. } => kinds::FLOOR,
            Request::Pin { .. } => kinds::PIN,
            Request::Unpin { .. } => kinds::UNPIN,
            Request::Get { .. } => kinds::GET,
            Request::List { .. } => kinds::LIST,
            Request::Size { .. } => kinds::SIZE,
            Request::CreateAt { .. } => kinds::CREATE_AT,
            Request::Drop { .. } => kinds::DROP,
            Request::Follow { .. } => kinds::FOLLOW,
            Request::Followers { .. } => kinds::FOLLOWERS,
            Request::Copy { .. } => kinds::COPY,
            Request::Restore { .. } => kinds::RESTORE,
            Request::Ordered { .. } => kinds::ORDERED,
        }
    }

    /// The request `frame` holds.
    ///
    /// # Errors
    ///
    /// SQLCODE -919 if it is malformed or of no kind of request.
    pub fn decode(frame: &[u8]) -> Result<Request> {
        let mut r = Reader::received(frame, WHAT);
        let kind = r.u8()?;
        let group = r.u64()?;
        let request = match kind {
            kinds::STATUS => Request::Status { group },
            kinds::CREATE => Request::Create { group },
            kinds::CLAIM => Request::Claim { group, nonce: r.u64()?, address: r.str()?, link: r.str()? },
            kinds::APPEND => Request::Append { group, epoch: r.u64()?, nonce: r.u64()?, records: records(&mut r)? },
            kinds::SYNC => Request::Sync { group, through: Lsn(r.u64()?), view: r.u64()? },
            kinds::READ => Request::Read { group, from: Lsn(r.u64()?), most: r.u32()? },
            kinds::FLOOR => Request::Floor { group, through: Lsn(r.u64()?) },
            kinds::PIN => Request::Pin { group, holder: r.u64()? },
            kinds::UNPIN => Request::Unpin { group, holder: r.u64()? },
            kinds::GET => Request::Get { group, name: r.str()?, offset: r.u64()?, most: r.u32()? },
            kinds::LIST => Request::List { group, prefix: r.str()? },
            kinds::SIZE => Request::Size { group, name: r.str()? },
            kinds::CREATE_AT => Request::CreateAt { group, base: Lsn(r.u64()?) },
            kinds::DROP => Request::Drop { group },
            kinds::FOLLOW => Request::Follow { group, holder: r.u64()?, address: r.str()? },
            kinds::FOLLOWERS => Request::Followers { group, nonce: r.u64()? },
            kinds::COPY => Request::Copy { group, to: r.u64()?, point: point(&mut r)? },
            kinds::RESTORE => Request::Restore { group, point: point(&mut r)?, order: r.bytes()?.to_vec() },
            kinds::ORDERED => Request::Ordered { group, order: r.bytes()?.to_vec() },
            other => return Err(r.corrupt(&format!("no request is of kind {other}"))),
        };
        r.finish()?;
        Ok(request)
    }
}

impl Answer {
    /// Its frame.
    ///
    /// # Errors
    ///
    /// SQLCODE -900 if a record or object is longer than a frame holds.
    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut out = vec![self.kind()];
        match self {
            Answer::Done => {}
            Answer::Status(status) => put_status(&mut out, status),
            Answer::Claimed { view, at } => {
                out.put_u64(*view);
                out.put_u64(at.0);
            }
            Answer::Appended { view, positions } => {
                out.put_u64(*view);
                out.put_u32(turborel::bytes::count_of(positions.len()));
                for at in positions {
                    out.put_u64(at.0);
                }
            }
            Answer::Synced(at) => out.put_u64(at.0),
            Answer::Records { committed, records } => put_records(&mut out, *committed, records)?,
            Answer::Pinned(pinned) => {
                out.put_u64(pinned.manifest);
                out.put_u64(pinned.start.0);
                out.put_u64(pinned.through.0);
            }
            Answer::Bytes(bytes) => out.put_counted(bytes)?,
            Answer::Names(names) => {
                out.put_u32(turborel::bytes::count_of(names.len()));
                for name in names {
                    out.put_str(name);
                }
            }
            Answer::Size(size) | Answer::Heard(size) => out.put_u64(*size),
            Answer::Copied(copied) => {
                out.put_u64(copied.checkpoint.0);
                out.put_u64(copied.branch.0);
                out.put_u64(copied.records);
                out.put_u32(copied.timeline);
            }
            Answer::Refused(refusal) => put_refusal(&mut out, refusal),
        }
        Ok(out)
    }

    /// Its kind, the frame's first byte.
    fn kind(&self) -> u8 {
        match self {
            Answer::Done => kinds::DONE,
            Answer::Status(_) => kinds::STATUS_IS,
            Answer::Claimed { .. } => kinds::CLAIMED,
            Answer::Appended { .. } => kinds::APPENDED,
            Answer::Synced(_) => kinds::SYNCED,
            Answer::Records { .. } => kinds::RECORDS,
            Answer::Pinned(_) => kinds::PINNED,
            Answer::Bytes(_) => kinds::BYTES,
            Answer::Names(_) => kinds::NAMES,
            Answer::Size(_) => kinds::SIZE_IS,
            Answer::Heard(_) => kinds::HEARD,
            Answer::Copied(_) => kinds::COPIED,
            Answer::Refused(_) => kinds::REFUSED,
        }
    }

    /// The answer `frame` holds.
    ///
    /// # Errors
    ///
    /// SQLCODE -919 if it is malformed or of no kind of answer.
    pub fn decode(frame: &[u8]) -> Result<Answer> {
        let mut r = Reader::received(frame, WHAT);
        let answer = match r.u8()? {
            kinds::DONE => Answer::Done,
            kinds::STATUS_IS => Answer::Status(status(&mut r)?),
            kinds::CLAIMED => Answer::Claimed { view: r.u64()?, at: Lsn(r.u64()?) },
            kinds::APPENDED => {
                let view = r.u64()?;
                let count = r.u32()?;
                Answer::Appended { view, positions: (0..count).map(|_| r.u64().map(Lsn)).collect::<Result<_>>()? }
            }
            kinds::SYNCED => Answer::Synced(Lsn(r.u64()?)),
            kinds::RECORDS => read_records(&mut r)?,
            kinds::PINNED => Answer::Pinned(Pinned { manifest: r.u64()?, start: Lsn(r.u64()?), through: Lsn(r.u64()?) }),
            kinds::BYTES => Answer::Bytes(r.bytes()?.to_vec()),
            kinds::NAMES => {
                let count = r.u32()?;
                Answer::Names((0..count).map(|_| r.str()).collect::<Result<_>>()?)
            }
            kinds::SIZE_IS => Answer::Size(r.u64()?),
            kinds::HEARD => Answer::Heard(r.u64()?),
            kinds::COPIED => {
                Answer::Copied(Copied { checkpoint: Lsn(r.u64()?), branch: Lsn(r.u64()?), records: r.u64()?, timeline: r.u32()? })
            }
            kinds::REFUSED => Answer::Refused(refusal(&mut r)?),
            other => return Err(r.corrupt(&format!("no answer is of kind {other}"))),
        };
        r.finish()?;
        Ok(answer)
    }
}

#[cfg(test)]
mod tests;
