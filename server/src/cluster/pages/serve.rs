//! \[EXTENSION\] A page node's answers to compute nodes (RULES.md D3106):
//! a range's status, its newest checkpoint pinned, and the objects of its
//! space in the store. A range not kept is no group the node holds, and
//! one kept and not open yet says why.

use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};

use turborel::disk::store::space_name;
use turborel::error::{Code, Result};
use turborel_replication::Lsn;
use turborel_replication::service::{Answer, Pinned, Refusal, Request, Status};

use super::{Open, Range, Ranges, kept, range_path, refused};
use crate::replication::{Serve, TcpTransport};

/// The answer of `range`, kept and not open yet, to `request`: a status
/// of a group not known, and else a refusal telling why it is not open.
fn unopened(range: &Range, request: &Request) -> Answer {
    match request {
        Request::Status { .. } => Answer::Status(Status {
            known: false,
            serving: false,
            committed: Lsn(0),
            epoch: 0,
            leader: String::new(),
            link: String::new(),
            nonce: 0,
            floor: Lsn(0),
        }),
        Request::Create { .. }
        | Request::CreateAt { .. }
        | Request::Drop { .. }
        | Request::Follow { .. }
        | Request::Followers { .. }
        | Request::Claim { .. }
        | Request::Append { .. }
        | Request::Sync { .. }
        | Request::Read { .. }
        | Request::Floor { .. }
        | Request::Pin { .. }
        | Request::Unpin { .. }
        | Request::Get { .. }
        | Request::List { .. }
        | Request::Size { .. } => {
            let failed = range.failed.lock().unwrap_or_else(PoisonError::into_inner).clone();
            let why = failed.unwrap_or_else(|| "it is opening".to_owned());
            Answer::Refused(Refusal::Failed(format!("[EXTENSION] RULES.md D3106: range {} is not open yet: {why}", range.number)))
        }
    }
}

impl Serve for Ranges {
    fn answer(&self, request: &Request) -> Answer {
        let group = request.group();
        let Some(range) = self.range(group) else { return Answer::Refused(Refusal::NoGroup) };
        let Some(open) = range.open.get() else { return unopened(&range, request) };
        answered(open, group, request).unwrap_or_else(|e| {
            // An object not there is told as such, as a target says it.
            let why = if e.code == Code::Api { format!("no such object: {}", e.msg) } else { e.to_string() };
            Answer::Refused(Refusal::Failed(why))
        })
    }

    fn transport(&self, _group: u64) -> Option<Arc<TcpTransport>> {
        None
    }
}

/// The answer of `open`, range `range`'s database, to `request`.
fn answered(open: &Open, range: u64, request: &Request) -> Result<Answer> {
    let store = &*open.store;
    match request {
        Request::Status { .. } => Ok(Answer::Status(Status {
            known: true,
            serving: true,
            committed: Lsn(open.replayed.load(Ordering::Acquire)),
            epoch: 0,
            leader: String::new(),
            link: String::new(),
            nonce: 0,
            floor: Lsn(open.floor.load(Ordering::Acquire)),
        })),
        Request::Pin { .. } => newest(open, range),
        Request::Unpin { .. } => Ok(Answer::Done),
        Request::Get { name, offset, most, .. } => Ok(Answer::Bytes(store.read(within(range, name)?, *offset, *most)?)),
        Request::List { prefix, .. } => {
            let space = format!("{}/", space_name(&range_path(range)));
            let names = store.list(prefix)?.into_iter().filter(|name| name.starts_with(&space)).collect();
            Ok(Answer::Names(names))
        }
        Request::Size { name, .. } => Ok(Answer::Size(store.size(within(range, name)?)?)),
        Request::Create { .. }
        | Request::CreateAt { .. }
        | Request::Drop { .. }
        | Request::Follow { .. }
        | Request::Followers { .. }
        | Request::Claim { .. }
        | Request::Append { .. }
        | Request::Sync { .. }
        | Request::Read { .. }
        | Request::Floor { .. } => Err(refused("a page node keeps no log, so ask a log node")),
    }
}

/// `name`, if it is an object of range `range`'s space or a prefix of one.
fn within(range: u64, name: &str) -> Result<&str> {
    let space = space_name(&range_path(range));
    if name.strip_prefix(&space).is_some_and(|rest| rest.is_empty() || rest.starts_with('/')) {
        return Ok(name);
    }
    Err(refused(&format!("{name} is no object of range {range}")))
}

/// The newest checkpoint of `range` kept, as a compute node pins it.
fn newest(open: &Open, range: u64) -> Result<Answer> {
    let newest = kept(open, range)?.into_iter().max_by_key(|k| (k.through, k.manifest));
    let k = newest.ok_or_else(|| refused(&format!("range {range} has no checkpoint kept yet")))?;
    Ok(Answer::Pinned(Pinned { manifest: k.manifest, start: Lsn(k.start), through: Lsn(k.through) }))
}
