//! \[EXTENSION\] The rows a hand-off moves (RULES.md D3789). They are
//! written on the range taking them by one branch of the hand-off's own
//! transaction, so none is seen there until it commits, and deleted on
//! the range giving them by the same transaction as the bounds change.
//! First the rows of the keys handed are copied as the transaction reads
//! them, while the range giving them goes on serving every key. Then the
//! range's log is read on from where the oldest transaction open as the
//! copy began wrote first, each row a record there changed noted, and
//! each noted row read again and sent again, a row gone sent as deleted.
//! Each reading after goes on from where the oldest transaction open as
//! the one before began wrote first, so a change not committed as a row
//! was read is read again. Each reading's rows are read once every commit
//! given a timestamp as its place was taken is durable, as a commit notes
//! no first record. A branch over ranges prepared notes none either, so
//! while one is prepared a reading goes on from where the one before
//! did, and the copy begins at a moment none is (`unseen`).
//! Each write deletes its row's key first, so a row sent twice lands
//! once. A table with no primary key lies whole at one key, so it is
//! copied once its range's bounds lock is closed, as is every table of
//! a database with no log.

use std::collections::HashMap;
use std::sync::Arc;

use crate::catalog::{QualifiedName, TableDesc};
use crate::db::{Session, State};
use crate::error::{Code, Result, SqlError};
use crate::log::record::Change as Logged;
use crate::log::{Log, Lsn};
use crate::span::Interval;
use crate::span::branches::Batch;
use crate::span::keys::Keyed;
use crate::span::wire::{Change, Message};
use crate::storage::Row;
use crate::txn::Txn;

/// \[EXTENSION\] The rows of one hand-off, as its transaction moves them.
pub(super) struct Moving {
    /// The range taking them.
    pub(super) target: u64,
    /// The keys handed.
    pub(super) keys: Interval,
    /// Where the log is read on from, none for a database with no log.
    pub(super) from: Option<Lsn>,
    /// The rows a record read changed, by table and key: their primary
    /// keys' values.
    dirty: HashMap<(QualifiedName, Vec<u8>), Row>,
}

impl Moving {
    /// A hand-off of `keys` to `target`, its log read from `from`.
    pub(super) fn new(target: u64, keys: Interval, from: Option<Lsn>) -> Moving {
        Moving { target, keys, from, dirty: HashMap::new() }
    }
}

/// \[EXTENSION\] The tables a copy reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Which {
    /// Those with a primary key.
    Keyed,
    /// Those with none.
    Keyless,
    /// Every one.
    All,
}

impl Which {
    /// Whether it takes the table `keyed` makes the keys of.
    fn takes(self, keyed: &Keyed) -> bool {
        match self {
            Which::Keyed => keyed_by_rows(keyed),
            Which::Keyless => !keyed_by_rows(keyed),
            Which::All => true,
        }
    }
}

/// The tables of `st` that span ranges, with what makes their keys.
fn spanning(st: &State) -> Vec<(TableDesc, Keyed)> {
    st.catalog.tables().into_iter().filter_map(|t| Keyed::of(t).map(|k| (t.clone(), k))).collect()
}

/// Whether `keyed`'s table has a primary key, so its rows have keys of
/// their own.
fn keyed_by_rows(keyed: &Keyed) -> bool {
    !keyed.columns().is_empty()
}

impl Session {
    /// Copies the rows of `moving`'s keys of each table `which` takes to
    /// its target, as its transaction, begun now if it is not, reads them
    /// now.
    ///
    /// # Errors
    ///
    /// A read's or the branch's.
    pub(super) fn copy_handed(&self, moving: &Moving, which: Which) -> Result<()> {
        let call = self.enter()?;
        let st = call.state();
        let tx = self.ensure_transaction(st);
        tx.begin_statement(|| true)?;
        for (desc, keyed) in spanning(st) {
            if !which.takes(&keyed) {
                continue;
            }
            st.read_lock(&tx, &desc.name)?;
            let columns: Vec<usize> = (0..desc.columns.len()).collect();
            let mut out = Sending::new(st, &desc.name, moving.target);
            for read in Arc::clone(st.storage_of(&desc.name)?).scan(tx.id, &columns) {
                let (_, row) = read?;
                if moving.keys.holds(&keyed.key(&row)?) {
                    out.upsert(&tx, &keyed, row)?;
                }
            }
            out.flush(&tx)?;
        }
        Ok(())
    }

    /// Reads the log on from where `moving` read it last, noting the rows
    /// of its keys each record changed, then reads each again and sends it
    /// again. It gives how many it sent. The next reading goes on from the
    /// first record of the oldest transaction open now, so a change the
    /// rows read do not show yet is read again, or from where this one did
    /// while a branch over ranges is prepared (`unseen`). A database with
    /// no log notes none.
    ///
    /// # Errors
    ///
    /// A read's or the branch's; the log's.
    pub(super) fn tail_handed(&self, moving: &mut Moving) -> Result<usize> {
        let call = self.enter()?;
        let st = call.state();
        let (Some(log), Some(from)) = (st.log.as_ref(), moving.from) else { return Ok(0) };
        // A record of a transaction open now is read again by the next
        // reading, as the rows read below do not show it yet.
        let (end, next) = unseen(st, &**log)?;
        let next = next.unwrap_or(from);
        let tables: HashMap<QualifiedName, Keyed> = spanning(st).into_iter().map(|(d, k)| (d.name, k)).collect();
        for read in log.read_from(from) {
            let (at, bytes) = read?;
            if at >= end {
                break;
            }
            let record = crate::log::sealed::open(&bytes, &st.encodings, &st.types)?;
            note(moving, &tables, record.change)?;
        }
        moving.from = Some(next);
        let tx = self.ensure_transaction(st);
        tx.begin_statement(|| true)?;
        let mut dirty: Vec<_> = std::mem::take(&mut moving.dirty).into_iter().collect();
        dirty.sort_by(|a, b| a.0.cmp(&b.0));
        let sent = dirty.len();
        let mut out: Option<Sending> = None;
        for ((table, _), primary) in dirty {
            let Some(keyed) = tables.get(&table) else { continue };
            if out.as_ref().is_none_or(|o| o.table != table) {
                if let Some(done) = out.take() {
                    done.flush(&tx)?;
                }
                st.read_lock(&tx, &table)?;
                out = Some(Sending::new(st, &table, moving.target));
            }
            let found = super::super::served::located(st, &tx, &table, &primary)?;
            if let Some(o) = out.as_mut() {
                match found {
                    Some((_, row)) => o.upsert(&tx, keyed, row)?,
                    None => o.push(&tx, Change::Delete(primary))?,
                }
            }
        }
        out.map_or(Ok(()), |o| o.flush(&tx))?;
        Ok(sent)
    }

    /// Whether a table that spans ranges holds a row of `keys`, as a new
    /// snapshot reads it.
    ///
    /// # Errors
    ///
    /// A read's.
    pub(super) fn holds_handed(&self, keys: &Interval) -> Result<bool> {
        let held = self.trimmed_or_found(keys, false);
        drop(self.rollback());
        held.map(|found| found > 0)
    }

    /// Deletes the rows of `keys` of every table that spans ranges, as the
    /// transaction reads them now, the hand-off's bounds lock closed.
    ///
    /// # Errors
    ///
    /// A read's or a delete's.
    pub(super) fn trim_handed(&self, keys: &Interval) -> Result<u64> {
        self.trimmed_or_found(keys, true)
    }

    /// Deletes the rows of `keys` if `trim`, else finds them, giving how
    /// many.
    fn trimmed_or_found(&self, keys: &Interval, trim: bool) -> Result<u64> {
        let call = self.enter()?;
        let st = call.state();
        let tx = self.ensure_transaction(st);
        tx.begin_statement(|| true)?;
        let mut trimmed = 0_u64;
        for (desc, keyed) in spanning(st) {
            st.read_lock(&tx, &desc.name)?;
            let columns: Vec<usize> = (0..desc.columns.len()).collect();
            let mut gone = Vec::new();
            for read in Arc::clone(st.storage_of(&desc.name)?).scan(tx.id, &columns) {
                let (id, row) = read?;
                if keys.holds(&keyed.key(&row)?) {
                    gone.push(id);
                }
            }
            for id in gone {
                if trim {
                    st.delete_row(&tx, &desc.name, id)?;
                }
                trimmed = trimmed.saturating_add(1);
            }
        }
        Ok(trimmed)
    }
}

/// \[EXTENSION\] The log's end, and where a reading of it goes on from so
/// it passes no change the rows read after it do not show: the first
/// record of the oldest transaction open, or that end. A transaction
/// writes its records with its commit record, and a branch over ranges
/// with its prepare record, so neither notes a first record
/// (`txn/pending.rs`). So it returns once every commit given a timestamp
/// by then is durable, which every snapshot taken after shows, and while
/// a branch is prepared there is no such place, and none is given. The
/// gate shut, no record is being written, and each branch whose prepare
/// record is written is listed.
///
/// # Errors
///
/// SQLCODE -922 if a failed sync halted the durable timestamp first.
pub(super) fn unseen(st: &State, log: &dyn Log) -> Result<(Lsn, Option<Lsn>)> {
    let (end, next, latest) = {
        let _shut = st.tx.gate.shut();
        let end = log.end();
        let next = st.tx.branches.listed().is_empty().then(|| st.tx.oldest_logged().map_or(end, |first| first.min(end)));
        (end, next, st.tx.latest_commit())
    };
    st.tx.wait_durable(latest)?;
    Ok((end, next))
}

/// Notes in `moving` the rows of its keys `change` changed, of `tables`.
fn note(moving: &mut Moving, tables: &HashMap<QualifiedName, Keyed>, change: Logged) -> Result<()> {
    for (table, row) in changed(tables, change)? {
        let Some(keyed) = tables.get(&table).filter(|k| keyed_by_rows(k)) else { continue };
        let key = keyed.key(&row)?;
        if moving.keys.holds(&key) {
            let primary = keyed.columns().iter().map(|&c| row.get(c).cloned().unwrap_or(crate::value::Value::Null)).collect();
            moving.dirty.insert((table, key), primary);
        }
    }
    Ok(())
}

/// The rows `change` wrote, as they were and became, by table. A group
/// loaded into one of `tables` is refused, as its rows are not logged.
fn changed(tables: &HashMap<QualifiedName, Keyed>, change: Logged) -> Result<Vec<(QualifiedName, Row)>> {
    Ok(match change {
        Logged::Insert { table, after, .. } => vec![(table, after)],
        Logged::InsertRows { table, rows, .. } => rows.into_iter().map(|(_, row)| (table.clone(), row)).collect(),
        Logged::Update { table, before, after, .. } => vec![(table.clone(), before), (table, after)],
        Logged::Delete { table, before, .. } => vec![(table, before)],
        Logged::GroupLoaded(loaded) if tables.contains_key(&loaded.table) => {
            return Err(SqlError::new(
                Code::Unsupported,
                format!(
                    "[EXTENSION] RULES.md D3789: rows of {}.{} were loaded as a group while its keys were handed off",
                    loaded.table.auth, loaded.table.ident
                ),
            ));
        }
        Logged::GroupLoaded(_)
        | Logged::Commit { .. }
        | Logged::Abort { .. }
        | Logged::Prepared { .. }
        | Logged::Forgotten { .. }
        | Logged::Checkpoint
        | Logged::StatementUndone { .. }
        | Logged::Stale { .. }
        | Logged::LobPut { .. }
        | Logged::LobStale { .. }
        | Logged::Schema { .. }
        | Logged::Defined { .. }
        | Logged::CreateIndex { .. }
        | Logged::DropIndex { .. }
        | Logged::AlterIndex { .. }
        | Logged::Drop { .. }
        | Logged::AlterTable { .. }
        | Logged::Setting { .. }
        | Logged::User { .. }
        | Logged::Owner { .. }
        | Logged::Reconfiguration { .. }
        | Logged::Sequence { .. }
        | Logged::RoleCreator { .. }
        | Logged::UserLimits { .. }
        | Logged::UserRole { .. }
        | Logged::UserSignIn { .. }
        | Logged::UserProtected { .. }
        | Logged::UserStatementLog { .. }
        | Logged::StatementLogged(_)
        | Logged::Spatial(_)
        | Logged::RestorePoint { .. }
        | Logged::RangeRestored { .. }
        | Logged::Trained { .. }
        | Logged::Linked { .. }
        | Logged::Ranged(_) => Vec::new(),
    })
}

/// \[EXTENSION\] Writes of one table to the hand-off's branch on its
/// target, sent as large as a batch lets them grow.
struct Sending {
    table: QualifiedName,
    target: u64,
    batch: Batch,
    changes: Vec<Change>,
}

impl Sending {
    /// Writes of `table` to `target`, in batches as `st`'s settings say.
    fn new(st: &State, table: &QualifiedName, target: u64) -> Sending {
        Sending { table: table.clone(), target, batch: Batch::of(&st.settings), changes: Vec::new() }
    }

    /// Writes `row` whole, its key's row deleted first, of a table with
    /// a primary key; inserts it, of one with none.
    fn upsert(&mut self, tx: &Arc<Txn>, keyed: &Keyed, row: Row) -> Result<()> {
        if keyed_by_rows(keyed) {
            let primary = keyed.columns().iter().map(|&c| row.get(c).cloned().unwrap_or(crate::value::Value::Null)).collect();
            self.push(tx, Change::Delete(primary))?;
        }
        self.push(tx, Change::Insert(row))
    }

    /// Adds `change`, sending what it holds once it is a batch.
    fn push(&mut self, tx: &Arc<Txn>, change: Change) -> Result<()> {
        self.changes.push(change);
        if self.changes.len() >= self.batch.changes { self.send(tx) } else { Ok(()) }
    }

    /// Sends what it holds.
    fn send(&mut self, tx: &Arc<Txn>) -> Result<()> {
        if self.changes.is_empty() {
            return Ok(());
        }
        let write = Message::Write(self.table.clone(), std::mem::take(&mut self.changes));
        tx.spanned(|spanned| {
            let spanned = spanned
                .as_mut()
                .ok_or_else(|| SqlError::new(Code::Api, "[EXTENSION] RULES.md D3789: a hand-off runs only where a ranger is given"))?;
            spanned.handing = true;
            let types = spanned.types.clone();
            let branch = spanned.branch(self.target)?;
            branch.mark()?;
            branch.wrote = true;
            branch.ask(&write, &types).map(drop)
        })?
    }

    /// Sends what is left.
    fn flush(mut self, tx: &Arc<Txn>) -> Result<()> {
        self.send(tx)
    }
}
