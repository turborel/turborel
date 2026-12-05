//! \[EXTENSION\] The messages of a service link (RULES.md D3102). A node
//! asks a log node or a page node by a request, and is answered by one
//! answer, each a frame of the link whose first byte is its kind, taken in
//! `capabilities.rs`. Integers are little-endian, and strings and byte
//! strings are their length and then their bytes (`turborel::bytes`).
//!
//! ```text
//! STATUS  group                    CREATE  group
//! CLAIM   group nonce address      APPEND  group epoch nonce count (record)*
//! SYNC    group through            READ    group from most
//! FLOOR   group through            PIN     group holder
//! UNPIN   group holder             GET     group name offset most
//! LIST    group prefix             SIZE    group name
//! CREATEAT group base              DROP    group
//! ```
//!
//! A refusal says why, as a kind of its own and words for the operator,
//! with the member the node takes for the group's primary, if it knows
//! one, so a client asks there next.

use turborel::bytes::{Put, Reader};
use turborel::error::Result;

use crate::Lsn;
use crate::capabilities::service as kinds;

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
            | Request::Drop { group } => *group,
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
            Request::Pin { holder, .. } | Request::Unpin { holder, .. } => out.put_u64(*holder),
            Request::Get { name, offset, most, .. } => {
                out.put_str(name);
                out.put_u64(*offset);
                out.put_u32(*most);
            }
            Request::List { prefix: text, .. } | Request::Size { name: text, .. } => out.put_str(text),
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
            other => return Err(r.corrupt(&format!("no request is of kind {other}"))),
        };
        r.finish()?;
        Ok(request)
    }
}

/// The records `r` holds next, their count and then each.
fn records(r: &mut Reader<'_>) -> Result<Vec<Vec<u8>>> {
    let count = r.u32()?;
    (0..count).map(|_| r.bytes().map(<[u8]>::to_vec)).collect()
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
            Answer::Size(size) => out.put_u64(*size),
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
            kinds::REFUSED => Answer::Refused(refusal(&mut r)?),
            other => return Err(r.corrupt(&format!("no answer is of kind {other}"))),
        };
        r.finish()?;
        Ok(answer)
    }
}

/// Writes `status`.
fn put_status(out: &mut Vec<u8>, status: &Status) {
    out.put_u8(u8::from(status.known));
    out.put_u8(u8::from(status.serving));
    out.put_u64(status.committed.0);
    out.put_u64(status.epoch);
    out.put_str(&status.leader);
    out.put_str(&status.link);
    out.put_u64(status.nonce);
    out.put_u64(status.floor.0);
}

/// The status `r` holds next.
fn status(r: &mut Reader<'_>) -> Result<Status> {
    let (known, serving) = (r.u8()? != 0, r.u8()? != 0);
    let (committed, epoch, leader, link) = (Lsn(r.u64()?), r.u64()?, r.str()?, r.str()?);
    Ok(Status { known, serving, committed, epoch, leader, link, nonce: r.u64()?, floor: Lsn(r.u64()?) })
}

/// Writes the records read, through where the log is committed and each
/// record.
fn put_records(out: &mut Vec<u8>, committed: Lsn, records: &[(Lsn, Vec<u8>)]) -> Result<()> {
    out.put_u64(committed.0);
    out.put_u32(turborel::bytes::count_of(records.len()));
    for (at, record) in records {
        out.put_u64(at.0);
        out.put_counted(record)?;
    }
    Ok(())
}

/// The records read `r` holds next.
fn read_records(r: &mut Reader<'_>) -> Result<Answer> {
    let committed = Lsn(r.u64()?);
    let count = r.u32()?;
    let records = (0..count).map(|_| -> Result<(Lsn, Vec<u8>)> { Ok((Lsn(r.u64()?), r.bytes()?.to_vec())) }).collect::<Result<_>>()?;
    Ok(Answer::Records { committed, records })
}

/// The refusals' own kinds.
const NOT_PRIMARY: u8 = 1;
/// A writer fenced.
const FENCED: u8 = 2;
/// No such group.
const NO_GROUP: u8 = 3;
/// A failure.
const FAILED: u8 = 4;
/// A claim not committed yet.
const UNSETTLED: u8 = 5;
/// No room under the node's limit.
const FULL: u8 = 6;
/// A group a certificate does not bind (RULES.md D3590).
const UNBOUND: u8 = 7;

/// Writes `refusal`.
fn put_refusal(out: &mut Vec<u8>, refusal: &Refusal) {
    match refusal {
        Refusal::NotPrimary(primary) => {
            out.put_u8(NOT_PRIMARY);
            out.put_u32(primary.unwrap_or(0));
        }
        Refusal::Fenced(epoch) => {
            out.put_u8(FENCED);
            out.put_u64(*epoch);
        }
        Refusal::Unsettled(epoch) => {
            out.put_u8(UNSETTLED);
            out.put_u64(*epoch);
        }
        Refusal::NoGroup => out.put_u8(NO_GROUP),
        Refusal::Failed(why) => {
            out.put_u8(FAILED);
            out.put_str(why);
        }
        Refusal::Full(why) => {
            out.put_u8(FULL);
            out.put_str(why);
        }
        Refusal::Unbound(why) => {
            out.put_u8(UNBOUND);
            out.put_str(why);
        }
    }
}

/// The refusal `r` holds next. A primary of number 0 is none known.
fn refusal(r: &mut Reader<'_>) -> Result<Refusal> {
    Ok(match r.u8()? {
        NOT_PRIMARY => Refusal::NotPrimary(Some(r.u32()?).filter(|&p| p > 0)),
        FENCED => Refusal::Fenced(r.u64()?),
        UNSETTLED => Refusal::Unsettled(r.u64()?),
        NO_GROUP => Refusal::NoGroup,
        FAILED => Refusal::Failed(r.str()?),
        FULL => Refusal::Full(r.str()?),
        UNBOUND => Refusal::Unbound(r.str()?),
        other => return Err(r.corrupt(&format!("no refusal is of kind {other}"))),
    })
}

#[cfg(test)]
mod tests;
