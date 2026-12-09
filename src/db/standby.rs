//! \[DESIGN\] The standby seam (RULES.md D57). This is what replication
//! asks of a database whose log a group of replicas keeps. Replication
//! orders and moves records it never decodes. The database applies them by
//! its one replay (`db/recovery.rs`), and is told when to serve as primary
//! and when to stop. The calls come from replication's driver, never back
//! from a plug-in (RULES.md R-ERR-4).
//!
//! A database stands as its replica does. It serves, as every database
//! does unless told otherwise, and writes its changes to its log. It
//! follows a log another replica writes, from when it opens or first
//! replays until it is promoted, and takes no change (SQLCODE -917). Or it
//! is deposed once it stops serving as primary. It then takes no change
//! until it is opened again in place (`Standby::reopen`,
//! `standby/reopen.rs`), from its last checkpoint alone, and follows again.
//!
//! The changes it does not take are those it would write to its log, as a
//! failed sync stops them (RULES.md D25). These are a row change, the
//! commit of a transaction that wrote, and a definition. Reads and
//! rollbacks go on. A deposed database takes no checkpoint either, and a
//! following one takes its own kind, which logs nothing
//! (`checkpoint/following.rs`).
//!
//! A group commits a log record by record, so the records a following
//! database is given may end within a transaction. It holds the records of
//! each transaction not yet ended (`txn/followed.rs`), in a work area's
//! bytes (MEMORY.WORK_BYTES) and a spill area past them. It replays them
//! with the record that ends the transaction, merged in position order
//! (`standby/merge.rs`). Every other record is replayed at once, as
//! recovery replays it wherever it stands. So each call replays what
//! recovery of the whole log so far would make of it, with the
//! transactions left open undone.
//!
//! A view change may keep records that had not committed [VRR §4.2], so a
//! transaction's first records may survive while its deposed primary
//! never appends its commit. Promoted, the database ends each transaction
//! it holds open. It appends an abort record of each to its new log and
//! syncs it before it serves, so each replica following that log ends it
//! too. \[EXTENSION\] A branch over ranges prepared is kept again instead,
//! as recovery keeps one (`db/recovery/branches.rs`, RULES.md D3776).
//!
//! A replica the log alone no longer brings up to date takes the
//! primary's export (`Standby::export`, `db/export.rs`). That is its last
//! checkpoint's image and its durable files, which replication moves
//! without decoding. The replica installs it (`Standby::import`,
//! `standby/import.rs`) and opens again in place from it, following from
//! the first record of the oldest transaction open at the checkpoint
//! (`image.start`).
//!
//! A table that keeps state outside the database's directory and log is
//! refused in a database a group keeps. The database is not opened to
//! follow, given records, promoted or exported while one exists
//! (`standby/elsewhere.rs`).
//!
//! A database kept by no group whose log failed is opened again in place
//! by the same means, recovered from its whole log (`standby/alone.rs`,
//! RULES.md D3820).

mod alone;
#[cfg(test)]
mod anchored;
mod elsewhere;
mod grouped;
mod import;
mod marked;
mod merge;
mod moved;
mod passed;
mod reopen;

use std::collections::BTreeMap;
use std::sync::Arc;

pub use self::grouped::{Grouping, Regrouping};
pub(in crate::db) use self::grouped::{already_members, outcome_unknown};
use self::merge::{Merged, Stream};
pub(in crate::db) use self::reopen::Opening;
use super::export::StateSource;
use super::recovery::{Definitions, RecoveryReport};
use super::{Database, State, api};
use crate::diagnostics::{Event, StorageBound};
use crate::error::{Result, SqlError};
use crate::files::Space;
use crate::log::record::{Change, Record};
use crate::log::{Log, Lsn, sealed};
use crate::spill::ListSpace;
use crate::sync::lock_builtin;
use crate::txn::{Followed, FollowedRecords, Held, NO_TRANSACTION, TxId};

/// \[DESIGN\] A database as a replica of a group sees it (RULES.md D57).
/// The module's documentation tells how it stands.
pub trait Standby: Send + Sync {
    /// Applies `records`, each a position and the bytes a log holds there,
    /// in position order, by the database's one replay. From then on it
    /// follows, taking no change until it is promoted. The records follow
    /// those it was given before, from the log's start or from where its
    /// last checkpoint or replay left it. The records of a transaction not
    /// yet ended are held, and replayed with the record that ends it, in
    /// this call or a later one. Calls take turns, as one driver makes
    /// them. Returns the position of the last record taken, 0 if none was.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if it was deposed; -900, SQLSTATE TBR02, if it holds a
    /// table keeping state outside its directory and log, or a record makes
    /// one (`standby/elsewhere.rs`); the replay's (SQLCODE -916 for a
    /// malformed record), none of the records then taken.
    fn replay(&self, records: &mut dyn Iterator<Item = Result<(Lsn, Vec<u8>)>>) -> Result<Lsn>;
    /// Serves as primary, writing to `log` from the next transaction on, so
    /// it takes changes again. Each transaction of the log it followed
    /// that is not ended is first rolled back, its abort record appended
    /// to `log` and synced. It begins no timeline, as `log` goes on with
    /// the one it followed, and archives again once it has listed the
    /// archive and claimed its timeline there (RULES.md D1599). One opened
    /// again in place to write (`Database::reopen_over_to_write`) takes
    /// logins and statements from then on (RULES.md D4210).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if it was deposed; -900, SQLSTATE TBR02, if it holds a
    /// table keeping state outside its directory and log; `log`'s,
    /// appending or syncing an abort record. It then still follows, the
    /// transactions still open.
    fn promote(&self, log: Arc<dyn Log>) -> Result<()>;
    /// Stops serving, so it takes no change until it is opened again. Its
    /// commits in doubt stay so (RULES.md D25).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a lock is poisoned.
    fn depose(&self) -> Result<()>;
    /// Opens it again in place, deposed or following, from its files. Its
    /// state is recovered from its last checkpoint, and then the records
    /// after it are followed through the position its log tells it the
    /// group committed (`Log::committed`), a transaction still open there
    /// held (RULES.md D1413). It then follows, the same handle, its jobs,
    /// settings and sinks kept, and sessions begun before refused
    /// (`Database::open_following`). Returns through where it holds the log.
    /// The records after, once committed, are given it again.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if it was not opened from its files, or serves; as
    /// `Database::open_following`.
    fn reopen(&self) -> Result<Lsn>;
    /// \[EXTENSION\] An export of it, as it is now. That is its last
    /// checkpoint's image and its durable files, for a replica behind to install
    /// (`Database::export`). While the export lives, it takes no
    /// checkpoint.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if it was not opened from its files, or recorded no
    /// checkpoint; -900, SQLSTATE TBR02, if it holds a table keeping state
    /// outside its directory and log; -915 if a file cannot be read.
    fn export(&self) -> Result<Box<dyn StateSource>>;
    /// \[EXTENSION\] Installs `source`, an export of the primary's
    /// database, in place of its own state, deposed or following. Its
    /// durable files are replaced by the export's, the export's image is
    /// recorded as its catalog's, and it is opened again from it,
    /// following. Returns through where it then holds the log, the record
    /// before the image's start.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if it was not opened from its files, or serves; -915
    /// if a file cannot be written; as `Database::open_following`.
    fn import(&self, source: Box<dyn StateSource>) -> Result<Lsn>;
    /// \[EXTENSION\] Retires it, as its replica was removed from the group
    /// (RULES.md D57, reconfiguration). It serves nothing more, not even
    /// reads (SQLCODE -917), until the operator stops the server.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a lock is poisoned.
    fn retire(&self) -> Result<()>;
    /// \[DESIGN\] The room its files leave under STORAGE.MAX_BYTES, which
    /// its driver reports to the group's other members (RULES.md D1483).
    /// None of a database opened from no directory, or closed, and by
    /// default.
    fn space(&self) -> Option<Space> {
        None
    }
    /// \[DESIGN\] The bytes of `space`'s files that a state transfer's
    /// staging holds, so the limit its driver tells a fetch refused room
    /// counts the files it keeps and not what the refused fetch staged
    /// (RULES.md D4271). None by default.
    fn staged(&self) -> u64 {
        0
    }
    /// \[DESIGN\] Takes `allows` as the least room the group's other
    /// members leave, the least of their `Space::allows`, which a change
    /// it takes must fit as it fits its own (RULES.md D1483). By default it
    /// is not held.
    fn hold_group(&self, _allows: u64) {}
    /// \[DESIGN\] Tells `bound`, a bound STORAGE.MAX_BYTES set on what its
    /// replica keeps on its own (RULES.md D3421). By default it is not told.
    fn tell_bound(&self, _bound: StorageBound) {}
    /// \[DESIGN\] Takes a checkpoint now, as a replica that refused its
    /// state as before its journal begins asks, so the next export holds
    /// what it holds now (RULES.md D3805). A failure an operator must know of is told as an event,
    /// and the export is then of its last checkpoint. By default it takes
    /// none.
    fn checkpoint_asked(&self) {}
    /// \[DESIGN\] Whether it awaits its group's state, its files kept as
    /// they were found and none opened, as its log was lost (RULES.md
    /// D3806). It is then promoted only once it took the state or the
    /// group's whole log. By default it does not.
    fn awaits_state(&self) -> bool {
        false
    }
}

/// How following a log treats a record, as recovery's replay does. It is
/// replayed at once, held with its transaction's, or ends its transaction.
enum Scope {
    /// Replayed at once, as recovery makes it wherever it stands.
    Now,
    /// Held until its transaction ends, as recovery makes it only as its
    /// transaction ends.
    Open(TxId),
    /// Ends its transaction, replayed with the records held of it.
    Ends(TxId),
}

/// The scope of `record`. Each kind is matched without a wildcard, as in
/// the replay (RULES.md D57), so a kind added does not compile until it is
/// placed.
fn scope(record: &Record) -> Scope {
    let tx = record.tx;
    let of_transaction = match &record.change {
        Change::Commit { .. } | Change::Abort { .. } => return Scope::Ends(tx),
        // A session's `<schema definition>` is made as its transaction
        // commits; outside one, at once (`Database::definition_at`).
        Change::Insert { .. }
        | Change::InsertRows { .. }
        | Change::GroupLoaded(_)
        | Change::Update { .. }
        | Change::Delete { .. }
        | Change::StatementUndone { .. }
        | Change::Drop { .. }
        | Change::AlterTable { .. }
        | Change::Defined { .. }
        | Change::Spatial(_)
        | Change::Schema { .. }
        | Change::LobPut { .. }
        // [EXTENSION] RULES.md D3776. Held with its branch, which a promotion keeps again.
        | Change::Prepared { .. } => true,
        Change::CreateIndex { .. }
        | Change::DropIndex { .. }
        | Change::AlterIndex { .. }
        | Change::Setting { .. }
        | Change::User { .. }
        | Change::Owner { .. }
        | Change::RoleCreator { .. }
        | Change::UserLimits { .. }
        | Change::UserRole { .. }
        | Change::UserSignIn { .. }
        | Change::UserProtected { .. }
        | Change::UserStatementLog { .. }
        | Change::StatementLogged(_)
        | Change::Reconfiguration { .. }
        | Change::Sequence { .. }
        | Change::Checkpoint
        | Change::RestorePoint { .. }
        // [EXTENSION] RULES.md D3777. Its transaction ended before it.
        | Change::Forgotten { .. }
        | Change::RangeRestored { .. }
        | Change::Stale { .. }
        | Change::LobStale { .. }
        | Change::Trained { .. }
        | Change::Linked { .. }
        | Change::Ranged(_) => false,
    };
    if of_transaction && tx != NO_TRANSACTION { Scope::Open(tx) } else { Scope::Now }
}

impl Standby for Database {
    fn space(&self) -> Option<Space> {
        self.snapshot().ok().and_then(|st| st.files.space())
    }

    fn staged(&self) -> u64 {
        self.snapshot().ok().map_or(0, |st| st.files.staged())
    }

    fn hold_group(&self, allows: u64) {
        if let Ok(st) = self.snapshot() {
            st.files.hold_group(allows);
        }
    }

    fn tell_bound(&self, bound: StorageBound) {
        self.emit(&Event::StorageBound { bound });
    }

    fn checkpoint_asked(&self) {
        // A failure an operator must know of is told as it is noted, and
        // the export is then of the last checkpoint taken.
        drop(self.checkpoint());
    }

    fn awaits_state(&self) -> bool {
        matches!(self.state_awaited(), Ok(true))
    }

    fn replay(&self, records: &mut dyn Iterator<Item = Result<(Lsn, Vec<u8>)>>) -> Result<Lsn> {
        // [DESIGN] RULES.md D3806. Awaiting its group's state, it holds
        // nothing, so it is given the log from its first record, the
        // group's whole log, and is made anew to take it.
        self.take_whole_log()?;
        let (tx, space) = {
            let st = self.snapshot()?;
            (Arc::clone(&st.tx), st.list_space())
        };
        refuse_deposed(tx.held(), "replays a log")?;
        self.join_group("given a group's records")?;
        // Taking turns with a checkpoint of what it follows.
        let turn = tx.replaying.take("a replay")?;
        let (encodings, types) = self.openers()?;
        let mut taken = Vec::new();
        let mut marked = lock_builtin(&tx.following).marked;
        for read in records {
            let (at, bytes) = read?;
            // [EXTENSION] RULES.md D3751. A range restored in place is not
            // followed past its mark, as what follows is the restored range's.
            if marked::stops(at, &bytes, marked) {
                marked = marked.or(Some(at));
                break;
            }
            let record = sealed::open(&bytes, &encodings, &types)?;
            taken.push((at, bytes, record));
        }
        lock_builtin(&tx.following).marked = marked;
        tx.hold(Some(Held::Following));
        // [DESIGN] RULES.md D1580. Its indexes train nothing of their own.
        self.follow_indexes(true)?;
        tx.begin_following();
        let last = taken.last().map_or(Lsn(0), |&(at, _, _)| at);
        // Taken out while records are held, as holding them may write to a
        // spill area, a plug-in (RULES.md R-ERR-4); calls take turns.
        let mut followed = std::mem::take(&mut *lock_builtin(&tx.followed));
        let image = lock_builtin(&tx.following).image;
        let sorted = sort_out(taken, &mut followed, (&space, image));
        *lock_builtin(&tx.followed) = followed;
        if let Some(e) = sorted.failed {
            self.emit(&Event::Failed(e));
        }
        // [DESIGN] RULES.md D1504. Through where it replayed moves only once
        // the records are applied, with the covered timestamp.
        self.replay_now(sorted.now, sorted.ended, last)?;
        self.made_anew_held()?;
        drop(turn);
        self.checkpoint_if_due(None);
        Ok(last)
    }

    fn promote(&self, log: Arc<dyn Log>) -> Result<()> {
        let tx = Arc::clone(&self.snapshot()?.tx);
        refuse_deposed(tx.held(), "is promoted")?;
        // [EXTENSION] RULES.md D3751. Stopped before a restore's mark, it
        // holds a range that no longer is.
        if lock_builtin(&tx.following).marked.is_some() {
            return Err(api(
                "[EXTENSION] RULES.md D3751: a database stopped before a restore's mark is opened again before it is promoted",
            ));
        }
        self.join_group("promoted")?;
        // [EXTENSION] RULES.md D3776. A branch prepared is replayed with no
        // end, so it is left open, and kept again once it serves.
        let kinds: Vec<(TxId, bool)> = lock_builtin(&tx.followed).iter().map(|(id, held)| (*id, held.prepared)).collect();
        let open: Vec<TxId> = kinds.iter().filter(|(_, prepared)| !prepared).map(|(id, _)| *id).collect();
        let prepared = kinds.iter().filter(|(_, prepared)| *prepared).map(|(id, _)| id);
        tx.branches.leave(Vec::new());
        let mut ends = Vec::new();
        for &id in &open {
            let record = Record { tx: id, change: Change::Abort { at: 0 } };
            ends.push((log.append(&record.encode())?, record));
        }
        let last = ends.last().map(|&(last, _)| last);
        if let Some(last) = last {
            log.sync(last)?;
        }
        let held: Vec<FollowedRecords> = {
            let mut followed = lock_builtin(&tx.followed);
            open.iter().chain(prepared).filter_map(|id| followed.remove(id)).collect()
        };
        crate::repro_trace(&format!("promote synced its aborts {open:?}"));
        self.replay_now(ends, held, last.unwrap_or_default())?;
        // [DESIGN] RULES.md D1584. A run of the whole a crash cut ends in
        // no log it will follow, so its index is built of its rows.
        let began = std::time::Instant::now();
        crate::repro_trace("promote builds the cut runs");
        let cut = self.build_cut_runs()?;
        crate::repro_trace(&format!("promote built the cut runs {cut:?} in {:?}", began.elapsed()));
        self.set_log(log)?;
        // [DESIGN] RULES.md D1503. Its commits from now are past every
        // timestamp it was given, and what it applied is read.
        tx.unfollow();
        // Where its archive stood is relisted and claimed (RULES.md D1599).
        self.archive_forgotten()?;
        // [EXTENSION] RULES.md D4304. It takes changes again to keep its
        // branches again, but serves no statement until they hold their
        // locks, so none writes over what the log holds prepared.
        self.service_opening();
        tx.hold(None);
        self.keep_branches_again()?;
        // [EXTENSION] RULES.md D4210. One opened again to write is being
        // opened until it writes, so no statement met it following.
        self.service_opened();
        // [DESIGN] RULES.md D1580. Its indexes train again, as maintenance
        // finds them due.
        self.follow_indexes(false)?;
        crate::repro_trace("promote logs the wholes");
        self.log_wholes(&cut)?;
        crate::repro_trace(&format!("promote logged the wholes, promote took {:?}", began.elapsed()));
        self.snapshot()?.note_due_maintenance();
        self.maintain_if_due();
        self.archive_settings_applied()
    }

    fn depose(&self) -> Result<()> {
        self.snapshot()?.tx.hold(Some(Held::Deposed));
        Ok(())
    }

    fn reopen(&self) -> Result<Lsn> {
        self.reopen_in_place()
    }

    fn export(&self) -> Result<Box<dyn StateSource>> {
        Database::export(self)
    }

    fn import(&self, source: Box<dyn StateSource>) -> Result<Lsn> {
        self.import_state(source)
    }

    fn retire(&self) -> Result<()> {
        self.mark_retired();
        self.snapshot()?.tx.hold(Some(Held::Retired));
        Ok(())
    }
}

/// What a call to `replay` does with the records it took, which it
/// replays at once or holds, and the first failure to spill those it holds.
struct Sorted {
    /// The records replayed at once, in position order.
    now: Vec<(Lsn, Record)>,
    /// The records held of each transaction those end.
    ended: Vec<FollowedRecords>,
    /// The spill area's failure. The records are held all the same, in
    /// memory.
    failed: Option<SqlError>,
}

/// Sorts out `taken`, each a position, its bytes and its record. Each is
/// replayed at once, held in `followed` with its transaction's, spilling
/// in `space`, or ends its transaction, whose records held are taken. A
/// record before `image`, the position the checkpoint it was opened from
/// holds every record before, is applied already, but held with a
/// transaction it holds again (`db/standby/reopen.rs`).
fn sort_out(
    taken: Vec<(Lsn, Vec<u8>, Record)>,
    followed: &mut BTreeMap<TxId, FollowedRecords>,
    (space, image): (&ListSpace, Lsn),
) -> Sorted {
    let mut sorted = Sorted { now: Vec::new(), ended: Vec::new(), failed: None };
    for (at, bytes, record) in taken {
        let applied = at < image;
        match scope(&record) {
            Scope::Now => {
                if !applied {
                    sorted.now.push((at, record));
                }
            }
            Scope::Open(id) => {
                let held = followed.entry(id).or_insert_with(|| FollowedRecords::new(space.clone()));
                // [EXTENSION] RULES.md D4304. An anchor's prepare is not
                // kept again, so a promotion ends it as an open one, under
                // presumed abort, and no follower holds it open for good.
                held.prepared |= matches!(&record.change, Change::Prepared { ranges, .. } if ranges.is_empty());
                if let Err(e) = held.push(Followed { at, bytes }) {
                    sorted.failed.get_or_insert(e);
                }
            }
            Scope::Ends(id) => {
                let ended = followed.remove(&id);
                if !applied {
                    sorted.ended.extend(ended);
                    sorted.now.push((at, record));
                }
            }
        }
    }
    sorted
}

impl Database {
    /// Replays `now` and the records `ended` hold, merged in position
    /// order, by the one replay; then makes the index entries of the rows
    /// it touched, as index entries are not logged, and applies the
    /// settings it made. Then it has replayed through `last`, and its
    /// covered timestamp moves over the ends it applied
    /// (`txn/followed/covered.rs`).
    fn replay_now(&self, now: Vec<(Lsn, Record)>, ended: Vec<FollowedRecords>, last: Lsn) -> Result<()> {
        if now.is_empty() && ended.is_empty() {
            self.snapshot()?.tx.settle_covered(last);
            return Ok(());
        }
        let (encodings, types) = self.openers()?;
        let open = |held: Result<Followed>| held.and_then(|f| Ok((f.at, sealed::open(&f.bytes, &encodings, &types)?)));
        let mut streams: Vec<Stream<'_>> = vec![Box::new(now.into_iter().map(Ok))];
        streams.extend(ended.into_iter().map(|held| -> Stream<'_> { Box::new(held.into_records().map(open)) }));
        // The entries its checkpoint saw awaiting collection, met after it.
        let image = lock_builtin(&self.snapshot()?.tx.following).image;
        let (_, mut touched) = self.replay_records(&mut Merged::new(streams), Definitions::Following(image))?;
        // Counted toward its next checkpoint, as the changes it would log.
        let changes = u64::try_from(touched.len()).unwrap_or(u64::MAX);
        self.snapshot()?.tx.logged.fetch_add(changes, std::sync::atomic::Ordering::Relaxed);
        self.change(|st: &mut State| st.mend_indexes(&mut touched, |_| true, &mut RecoveryReport::default()).map(drop))?;
        self.snapshot()?.tx.settle_covered(last);
        // [DESIGN] The pass is asked for, for the garbage the replay left
        // (`State::note_replayed`, RULES.md D920).
        self.maintain_if_due();
        self.apply_settings()
    }
}

/// Refuses what a deposed or retired database, or one awaiting its
/// group's state, is asked to do, `what`. A deposed one is opened again
/// first.
fn refuse_deposed(held: Option<Held>, what: &str) -> Result<()> {
    match held {
        Some(Held::Deposed) => Err(api(format!("[DESIGN] RULES.md D57: a deposed database is opened again before it {what}"))),
        Some(Held::Retired) => Err(api(format!("[DESIGN] RULES.md D57: a retired database, its replica removed, never {what}"))),
        Some(Held::Awaiting) => {
            Err(api(format!("[DESIGN] RULES.md D3806: a database whose log was lost takes its group's state before it {what}")))
        }
        Some(Held::Following) | None => Ok(()),
    }
}
