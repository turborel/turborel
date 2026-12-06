//! \[EXTENSION\] (RULES.md D3775) The rows a transaction writes on other
//! ranges. A row is sent to the range whose bounds hold its key, as the
//! node knows them: its own range's, which it holds, else those it
//! learned (`span/map.rs`), else toward the key past its own. Its change
//! waits with the statement's others for that range's branch and goes in
//! one write of up to CLUSTER.BATCH_BYTES octets and CLUSTER.BATCH_CHANGES
//! changes (`settings/cluster.rs`), before anything reads the branch, and
//! at the statement's end. So a statement inserting many rows on a
//! range sends a few messages, not one a row, as a group of inserts is
//! written to a log at once in group commit [Gawlick and Kinkade, "Varieties
//! of Concurrency Control in IMS/VS Fast Path", IEEE Data Engineering
//! Bulletin 8(2), 1985].
//!
//! A range sent a key it does not hold changes nothing of that write and
//! says what it holds and which ranges are next to it. The node learns
//! that and sends each change of the write, and those after it, where its
//! key now goes, at most `FORWARDS` times, so a map out of date costs a
//! hop, never a wrong row (RULES.md D3772). A row inserted so keeps the
//! id the statement was given, which now names the row where it went.
//!
//! A statement's first message to a branch marks it there, so a failed
//! statement is undone on every range it reached and nothing else is
//! (`Spanned::undo_statement`). The transaction's savepoints are told a
//! branch before it is next sent work (`saved.rs`).

use std::mem;

use super::branches::{Branch, Queued, Spanned, lost};
use super::keys::Interval;
use super::link::Ranging;
use super::map::FORWARDS;
use super::remote::{INSERTED, remote};
use super::wire::{Change, Message, put_change, write_encoded};
use crate::error::{Code, Result, SqlError};
use crate::storage::{Row, RowId};

/// Where a key goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// The node's own range holds it.
    Here,
    /// That range holds it, or is toward it.
    Range(u64),
}

/// The error of a key no range holds.
pub(crate) fn nowhere() -> SqlError {
    SqlError::new(Code::Connection, "[EXTENSION] RULES.md D3772: no range holds the key, and none is known toward it")
        .with_state(crate::error::SqlState::RANGE_ELSEWHERE)
}

/// \[EXTENSION\] Where `key` goes, as `ranging` knows: here if the node's
/// range holds it or the node was told no bounds, else to the range its
/// map says holds it, else toward it from the ranges known nearest it
/// (`Ranging::toward`).
///
/// # Errors
///
/// SQLSTATE 08T03 if no range is known toward it.
pub(crate) fn route(ranging: &Ranging, key: &[u8]) -> Result<Route> {
    let Some(own) = ranging.bounds() else { return Ok(Route::Here) };
    if own.holds(key) {
        return Ok(Route::Here);
    }
    if let Some(range) = ranging.map().range_of(key).filter(|r| *r != own.range) {
        return Ok(Route::Range(range));
    }
    // The keys from `key` to the least past it, `key` alone.
    let mut past = key.to_vec();
    past.push(0);
    let point = Interval { low: key.to_vec(), high: Some(past) };
    match ranging.toward(&point) {
        0 => Err(nowhere()),
        range => Ok(Route::Range(range)),
    }
}

impl Branch {
    /// Tells it the transaction's savepoints if they changed since it was
    /// last sent work, so each falls where it was taken among its changes
    /// (`saved.rs`), and marks the statement running on it, once.
    ///
    /// # Errors
    ///
    /// SQLCODE -919 if the link is lost.
    pub(crate) fn mark(&mut self) -> Result<()> {
        if let Some(ids) = self.told.take() {
            self.link.send(Message::Savepoints(ids.clone()).encode())?;
            self.known = ids;
        }
        if !self.marked {
            self.link.send(Message::Mark.encode())?;
            self.marked = true;
        }
        Ok(())
    }
}

impl Spanned {
    /// \[EXTENSION\] A statement begins: nothing is marked yet, and the
    /// last one's rows are not kept.
    pub(crate) fn begin_statement(&mut self) {
        self.branches.values_mut().for_each(|b| b.marked = false);
        self.savepoints.iter_mut().for_each(|p| p.in_statement = false);
        self.images.clear();
        self.image_bytes = 0;
    }

    /// \[EXTENSION\] Queues `change` of `table`, whose row's key is `key`,
    /// for the branch on `range`, opening it if it is not yet, and gives
    /// the id of the row it inserts, if it does. The row it leaves is kept
    /// for the statement's checks.
    ///
    /// # Errors
    ///
    /// As `Spanned::branch` and `flush`. SQLCODE -910 past the branches
    /// whose rows ids name.
    pub(crate) fn queue(
        &mut self,
        ranging: &Ranging,
        range: u64,
        (table, key): (&crate::catalog::QualifiedName, Vec<u8>),
        change: Change,
    ) -> Result<Option<RowId>> {
        self.queue_hopped(range, Queued { table: table.clone(), change, key, id: None, hops: 0, at: 0 })?;
        let batch = self.batch;
        let full = self.branches.get(&range).is_some_and(|b| b.queued.len() >= batch.changes || b.wire.len() >= batch.bytes);
        let id = self.branches.get(&range).and_then(|b| b.queued.last()).and_then(|last| last.id);
        if full {
            self.flush(ranging)?;
        }
        Ok(id)
    }

    /// Queues `queued` for `range`, naming the row it inserts and keeping
    /// the row it leaves.
    fn queue_hopped(&mut self, range: u64, mut queued: Queued) -> Result<()> {
        let branch = self.branch(range)?;
        let named = match &mut queued.change {
            Change::Insert(row) => {
                let handle = INSERTED | branch.inserts;
                branch.inserts = branch.inserts.saturating_add(1);
                let id = remote(branch.index, handle)?;
                queued.change = Change::InsertId(handle, mem::take(row));
                Some(id)
            }
            Change::UpdateId(..) | Change::DeleteId(_) | Change::InsertId(..) | Change::Update(..) | Change::Delete(_) => None,
        };
        let image = match &queued.change {
            Change::InsertId(_, row) => named.map(|id| (id, Some(row))),
            Change::UpdateId(row_id, row) => Some((remote(branch.index, *row_id)?, Some(row))),
            Change::DeleteId(row_id) => Some((remote(branch.index, *row_id)?, None)),
            Change::Insert(_) | Change::Update(..) | Change::Delete(_) => None,
        };
        let image = image.map(|(id, row)| (id, row.cloned()));
        queued.id = named.or(queued.id);
        queued.at = branch.wire.len();
        put_change(&mut branch.wire, &queued.change);
        let size = branch.wire.len().saturating_sub(queued.at);
        branch.queued.push(queued);
        // Rows past the statement's share of memory are read from their
        // branches instead (`Batch::images`).
        match image {
            Some((id, Some(row))) if self.image_bytes.saturating_add(size) <= self.batch.images || self.images.contains_key(&id) => {
                self.image_bytes = self.image_bytes.saturating_add(size);
                self.images.insert(id, row);
            }
            Some((id, _)) => {
                self.images.remove(&id);
            }
            None => {}
        }
        Ok(())
    }

    /// \[EXTENSION\] Sends every change queued, each branch's in writes of
    /// one table each, as large as `batch` lets them grow, in order,
    /// sending on what a range says it does not hold.
    ///
    /// # Errors
    ///
    /// The error a branch answers with. SQLCODE -919 if a link is lost.
    /// SQLSTATE 08T03 if a key was sent on more than `FORWARDS` times.
    pub(crate) fn flush(&mut self, ranging: &Ranging) -> Result<()> {
        let batch = self.batch;
        while let Some(range) = self.branches.iter().find(|(_, b)| !b.queued.is_empty()).map(|(r, _)| *r) {
            let branch = self.branches.get_mut(&range).ok_or_else(|| lost("a branch opened is gone"))?;
            let (queued, wire) = (mem::take(&mut branch.queued), mem::take(&mut branch.wire));
            branch.mark()?;
            branch.wrote = true;
            let start = |n: usize| queued.get(n).map_or(wire.len(), |q| q.at);
            let mut from = 0;
            while from < queued.len() {
                let table = queued.get(from).map(|q| q.table.clone()).ok_or_else(|| lost("a write is gone"))?;
                // One change at least, then as many more of its table as fit.
                let mut end = from.saturating_add(1);
                while end < queued.len()
                    && end.saturating_sub(from) < batch.changes
                    && queued.get(end).is_some_and(|q| q.table == table)
                    && start(end.saturating_add(1)).saturating_sub(start(from)) <= batch.bytes
                {
                    end = end.saturating_add(1);
                }
                let bytes = write_encoded(&table, end.saturating_sub(from), wire.get(start(from)..start(end)).unwrap_or_default());
                let last = self.branches.get(&range).ok_or_else(|| lost("a branch opened is gone"))?.ask_bytes(bytes, &self.types)?.last;
                if let Message::Done(_) = last {
                    from = end;
                } else if let Message::Away(below, above, keys) = last {
                    ranging.learn(range, keys.clone());
                    ranging.learn_next(range, (below, above));
                    let rest = queued.into_iter().skip(from).collect();
                    self.sent_on(ranging, range, (below, above, &keys), rest)?;
                    break;
                } else {
                    return Err(lost(&format!("a branch answered a write with {last:?}")));
                }
            }
        }
        Ok(())
    }

    /// Queues again `rest`, which the range `from` refused, as it holds
    /// `keys` and is between `below` and `above`: each where its key goes
    /// now. A row changed whose key it does not hold is deleted there and
    /// inserted where its key goes, its id now naming it there.
    fn sent_on(&mut self, ranging: &Ranging, from: u64, (below, above, keys): (u64, u64, &Interval), rest: Vec<Queued>) -> Result<()> {
        let map = ranging.map();
        for mut q in rest {
            q.hops = q.hops.saturating_add(1);
            if q.hops > FORWARDS {
                return Err(nowhere());
            }
            let stays = matches!(q.change, Change::DeleteId(_)) || keys.holds(&q.key);
            let to = if stays {
                from
            } else {
                match map.range_of(&q.key).filter(|r| *r != from) {
                    Some(range) => range,
                    None if q.key.as_slice() < keys.low.as_slice() => below,
                    None => above,
                }
            };
            if !stays && (to == 0 || ranging.bounds().is_some_and(|own| own.range == to || own.holds(&q.key))) {
                return Err(nowhere());
            }
            let old = q.id;
            if to == from {
                self.queue_hopped(to, q)?;
                continue;
            }
            let change = mem::replace(&mut q.change, Change::Delete(Row::new()));
            if let Change::InsertId(_, row) = change {
                if let Some(old) = old {
                    self.moved_from(old, (to, q), Change::Insert(row))?;
                }
            } else if let Change::UpdateId(id, row) = change {
                let deleted =
                    Queued { change: Change::DeleteId(id), key: Vec::new(), id: None, hops: q.hops, table: q.table.clone(), at: 0 };
                self.queue_hopped(from, deleted)?;
                let index = self.branches.get(&from).map_or(0, |b| b.index);
                self.moved_from(remote(index, id)?, (to, q), Change::Insert(row))?;
            } else {
                q.change = change;
                self.queue_hopped(to, q)?;
            }
        }
        Ok(())
    }

    /// Queues `change` of `q` for `to`, the row of id `old` moved there.
    fn moved_from(&mut self, old: RowId, (to, mut q): (u64, Queued), change: Change) -> Result<()> {
        q.change = change;
        q.id = None;
        self.queue_hopped(to, q)?;
        if let Some(new) = self.branches.get(&to).and_then(|b| b.queued.last()).and_then(|last| last.id) {
            self.moved.insert(old, new);
        }
        Ok(())
    }

    /// \[EXTENSION\] The id row `id` has now, after the moves it took.
    pub(crate) fn now_named(&self, id: RowId) -> RowId {
        let mut at = id;
        for _ in 0..=FORWARDS {
            match self.moved.get(&at) {
                Some(next) => at = *next,
                None => break,
            }
        }
        at
    }

    /// \[EXTENSION\] The statement failed: what it queued is dropped, and
    /// every branch it marked undoes what it did there.
    ///
    /// # Errors
    ///
    /// The error a branch answers with. SQLCODE -919 if a link is lost.
    pub(crate) fn undo_statement(&mut self) -> Result<()> {
        // The savepoints it took are gone, as its undo cancels them.
        if self.savepoints.iter().any(|p| p.in_statement) {
            self.savepoints.retain(|p| !p.in_statement);
            self.retell();
        }
        self.images.clear();
        self.image_bytes = 0;
        let mut undone = Ok(());
        for branch in self.branches.values_mut() {
            branch.queued.clear();
            branch.wire.clear();
            if mem::take(&mut branch.marked) {
                undone = undone.and(branch.ask(&Message::Undo, &self.types).map(drop));
            }
        }
        undone
    }
}
