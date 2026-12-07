//! \[EXTENSION\] A page node's answers to compute nodes (RULES.md D3106):
//! a range's status, its newest checkpoint pinned, and the objects of its
//! space in the store, and of the spaces it is a copy of, whose objects its
//! files share (RULES.md D3732). A range not kept is no group the node
//! holds, and one kept and not open yet says why. A copy of a range is
//! made as `copied.rs` says (RULES.md D3730).

use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};

use turborel::error::{Code, Result};
use turborel_replication::Lsn;
use turborel_replication::service::{Answer, Pinned, Refusal, Request, Status};

use super::{Open, Range, Ranges, kept, refused};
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
        | Request::Size { .. }
        | Request::Copy { .. }
        | Request::Restore { .. }
        | Request::Ordered { .. } => {
            let failed = range.failed.lock().unwrap_or_else(PoisonError::into_inner).clone();
            let why = failed.unwrap_or_else(|| "it is opening".to_owned());
            Answer::Refused(Refusal::Failed(format!("[EXTENSION] RULES.md D3106: range {} is not open yet: {why}", range.number)))
        }
    }
}

impl Serve for Ranges {
    fn answer(&self, request: &Request) -> Answer {
        if let Request::Copy { group, to, point } = request {
            return self.copy_answer(*group, *to, point);
        }
        if let Request::Restore { group, point, order } = request {
            return self.restore_answer(*group, point, order);
        }
        let group = request.group();
        let Some(range) = self.range(group) else { return Answer::Refused(Refusal::NoGroup) };
        let Some(open) = range.open.get() else { return unopened(&range, request) };
        // [EXTENSION] RULES.md D3752. No checkpoint of a range being
        // restored, or whose restore is decided and not yet finished, is
        // pinned, so no writer or follower opens what is undone.
        if matches!(request, Request::Pin { .. })
            && (range.restoring.load(Ordering::Acquire) || open.db.restore_decided().map_or(true, |d| d.is_some()))
        {
            return Answer::Refused(Refusal::Failed(format!(
                "[EXTENSION] RULES.md D3106: range {group} is not open yet: it is restored in place"
            )));
        }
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
        Request::Get { name, offset, most, .. } => Ok(Answer::Bytes(store.read(within(open, range, name)?, *offset, *most)?)),
        Request::List { prefix, .. } => {
            let names = store.list(prefix)?.into_iter().filter(|name| of_spaces(open, name)).collect();
            Ok(Answer::Names(names))
        }
        Request::Size { name, .. } => Ok(Answer::Size(store.size(within(open, range, name)?)?)),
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
        | Request::Copy { .. }
        | Request::Restore { .. }
        | Request::Ordered { .. } => Err(refused("a page node keeps no log, so ask a log node")),
    }
}

/// Whether `name` is an object of one of `open`'s spaces, its range's own
/// or one it is a copy of (RULES.md D3732), or a prefix of one.
fn of_spaces(open: &Open, name: &str) -> bool {
    open.spaces.iter().any(|space| name.strip_prefix(space.as_str()).is_some_and(|rest| rest.is_empty() || rest.starts_with('/')))
}

/// `name`, if it is an object of range `range`, opened as `open`, as
/// `of_spaces` says.
fn within<'a>(open: &Open, range: u64, name: &'a str) -> Result<&'a str> {
    if of_spaces(open, name) {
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
