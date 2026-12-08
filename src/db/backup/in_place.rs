//! \[EXTENSION\] A cluster's range restored in place as of a point
//! (RULES.md D3750 to D3754). ALTER RANGE on the range's compute node asks
//! the range's restorer, an extension point the node registers
//! (`RangeRestorer`), and the page node keeping the range restores it with
//! the work this module gives. The range keeps its number, bounds and
//! group. Its store's space is put back to a kept checkpoint at or before
//! the point and recovered to the point through the log's records after
//! it, as a copy is (`backup/copies.rs`), but in the range's own space.
//!
//! The work is split at one decision, as ARIES makes a change durable by
//! one record and redoes the rest from it [Mohan et al., ARIES, ACM TODS
//! 17(1), 1992], and as a shadow page table is switched by one
//! write [Lorie, Physical Integrity in a Large Segmented Database, ACM
//! TODS 2(1), 1977]. `begin_restore_in_place` reads what the restore
//! needs while the range is whole: the checkpoint, the records from it to
//! the point, put as one object, and the timeline it begins. It pins the
//! checkpoint and then puts the intent, a descriptor of all that, which is
//! the decision. Before the intent nothing of the range has changed, so a
//! failure or a crash leaves the range as it was. After it the restore is
//! redone whole, as often as it is cut short, by `finish_restore_in_place`
//! (RULES.md D3752). That puts the space back to the checkpoint by a new
//! manifest, written as a copy's opening cut short is put back, recovers
//! it to the point, begins its timeline and checkpoints it, its own
//! records kept in memory past a position the page node gives, none let
//! go by the checkpoint. Each step is done again from the intent alone,
//! so a crash at any step leaves a range restored once the intent is
//! redone, never a mix of the two.
//! `end_restore_in_place` takes the intent away once the page node holds
//! the records in the range's log, and `let_go_restore` the pin and the
//! object after.
//!
//! A restore undoes the stretch of the log from its point to the mark its
//! page node appends (`log/record/marks.rs`, RULES.md D3751). A copy or a
//! restore as of a point on such a stretch, or reached only by reading
//! across one, is refused (`backup/copies.rs`), so no point mixes the
//! range's history before a restore with its history after.

use std::path::Path;
use std::sync::Arc;

use super::copies::{no_store, not_reached, take_records};
use super::{CopyReport, KeptRecords};
use crate::backup::seed::{RecoveryTarget, Seed, SeedPart};
use crate::backup::seeded::SeededLogs;
use crate::backup::timeline::Lineage;
use crate::db::files::Mode;
use crate::db::{Database, MEMBER, OpenOptions, api, record_member_file};
use crate::disk::io::FileSystem;
use crate::disk::store::Descriptor;
use crate::error::{Code, Result, SqlError, SqlState};
use crate::log::record::{Change, Ranged};
use crate::log::{Log, Lsn, MemoryLog, sealed};
use crate::settings::ARCHIVE_TIMELINE;
use crate::sync::{read, write};

/// \[EXTENSION\] What restores a cluster's range in place, an extension
/// point (RULES.md D3750, R-SAFE-3), registered by the range's compute
/// node with its database (`Database::set_range_restorer`). A database of
/// no cluster has none, and refuses ALTER RANGE.
///
/// The contract is this. `restore` returns once range `range` holds what
/// it held at `target` and no change after it, its compute node writing it
/// again, or with why it was refused, the range then as it was. It refuses
/// a range its node does not write. A restore decided and then cut short is
/// finished by the page node keeping the range, not undone. It never
/// panics. It is called by a session outside a transaction holding no
/// lock of the database, so it may depose the database and open it again
/// in place, as a compute node joining the restored range does (RULES.md
/// D3753), ending the service of the session that asked once it answers.
pub trait RangeRestorer: Send + Sync {
    /// Restores range `range` in place as of `target`.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 (SQLSTATE TBB02) if no kept checkpoint and the log
    /// reach the point; SQLCODE -910 if the range is not the node's;
    /// SQLCODE -919 (SQLSTATE 40003) if the page node's answer was lost,
    /// so whether it was restored is not known; else why it failed.
    fn restore(&self, range: u64, target: &RecoveryTarget) -> Result<CopyReport>;
    /// \[EXTENSION\] The range its node writes now, none while it writes
    /// none (RULES.md D4100). That is its range from the node's claim on,
    /// as a compute node claims as it starts and a standby follower once
    /// it took the range, and none while the node restores the range, once
    /// another writer fenced it, or once it stopped.
    fn written(&self) -> Option<u64>;
}

/// The refusal of a database with no restorer of ranges.
fn no_restorer(range: u64) -> SqlError {
    SqlError::new(
        Code::Unsupported,
        format!(
            "[EXTENSION] RULES.md D3750: range {range} is restored on the compute node of a cluster's range, and this database is none"
        ),
    )
}

/// The refusal of a restore as of a point past the log's end, `fence`.
fn past_fence(target: &RecoveryTarget, fence: Lsn) -> SqlError {
    let why = match target {
        RecoveryTarget::Time(t) => format!("the time {t} microseconds from 1970 is later than now"),
        RecoveryTarget::Position(p) => format!("position {} is not reached yet, the range's log ending before position {}", p.0, fence.0),
        RecoveryTarget::End | RecoveryTarget::Point(_) => {
            format!("the point is not reached yet, the range's log ending before position {}", fence.0)
        }
    };
    SqlError::new(Code::Api, format!("[EXTENSION] RULES.md D3750: {why}")).with_state(SqlState::RECOVERY_TARGET_NOT_REACHED)
}

impl Database {
    /// \[EXTENSION\] Sets what restores this database's cluster range in
    /// place, or none (RULES.md D3750). A compute node sets it.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if its lock is poisoned.
    pub fn set_range_restorer(&self, restorer: Option<Arc<dyn RangeRestorer>>) -> Result<()> {
        *write(self.restorer_slot())? = restorer;
        Ok(())
    }

    /// \[EXTENSION\] The cluster range this database's node writes now, as
    /// its restorer tells, none if none is set (RULES.md D4100). A server
    /// serves a connection naming that range, whatever role its node
    /// started in, so a standby that took its range serves it.
    pub fn written_range(&self) -> Option<u64> {
        read(self.restorer_slot()).ok()?.as_ref()?.written()
    }

    /// \[EXTENSION\] Restores range `range` in place as of `target` through
    /// the restorer set (RULES.md D3750), as ALTER RANGE does. The node's
    /// joining of the restored range is the database's own work, not the
    /// calling session's (RULES.md D4211).
    ///
    /// # Errors
    ///
    /// SQLCODE -900 (SQLSTATE 0A000) if none is set; else as
    /// `RangeRestorer::restore`.
    pub fn restore_range(&self, range: u64, target: &RecoveryTarget) -> Result<CopyReport> {
        let restorer = read(self.restorer_slot())?.clone().ok_or_else(|| no_restorer(range))?;
        // [EXTENSION] RULES.md D4211. The node joins the restored range
        // within the call, opening the database again, which ends the
        // service the call was admitted under, so the joining is the
        // database's own work and refused by nothing.
        let _own = Database::unadmitted();
        restorer.restore(range, target)
    }

    /// \[EXTENSION\] Decides the restore in place of this database, a
    /// range's page node's, as of `target`, as the module says (RULES.md
    /// D3752). Its log ends before `fence`, the page node's claim made by
    /// `order`, the compute node's, which the intent keeps, so no writer
    /// adds to it. `check` is given the restore's branch, the last
    /// record it holds, before anything is decided, and refuses the restore
    /// by failing.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is not kept on a store or a restore of
    /// it is decided already; SQLCODE -910 (SQLSTATE TBB02) if no kept
    /// checkpoint and the log reach the point, it is at or past `fence`,
    /// or it lies on a stretch a restore undid or past one; as `check`; else
    /// as the store fails. Before the intent is put, nothing of the range
    /// has changed.
    pub fn begin_restore_in_place(
        &self,
        target: &RecoveryTarget,
        (fence, order): (Lsn, &[u8]),
        check: &dyn Fn(Lsn) -> Result<()>,
    ) -> Result<CopyReport> {
        let files = self.exported_files()?;
        let (fs, dir) = (&files.dir.0, &files.dir.1);
        let versions = fs.versions().ok_or_else(no_store)?;
        if versions.restore_intent(dir)?.is_some() {
            return Err(api("[EXTENSION] RULES.md D3752: a restore of the range is decided already, and is finished first"));
        }
        let st = self.snapshot()?;
        match target {
            RecoveryTarget::Position(p) if *p >= fence => return Err(past_fence(target, fence)),
            RecoveryTarget::Time(t) if *t > st.clock.now() => return Err(past_fence(target, fence)),
            RecoveryTarget::End => return Err(not_reached(target)),
            RecoveryTarget::Position(_) | RecoveryTarget::Time(_) | RecoveryTarget::Point(_) => {}
        }
        // No checkpoint drops a kept checkpoint or truncates the log while
        // the restore reads them.
        let hold = files.checkpointer.taking.hold("a restore in place")?;
        let decided = (|| {
            let kept = versions.checkpoints(dir)?;
            let k = self.copy_checkpoint(&kept, target)?;
            let log = st.log.clone().ok_or_else(|| api("[EXTENSION] a database kept in files has a log"))?;
            let (writing, _) = self.backup_formats()?;
            let (store, name) = (versions.store(), versions.restore_log(dir));
            // The records of a decision cut short before its intent go.
            if store.list(&name)?.contains(&name) {
                store.remove(&name)?;
            }
            let taken = take_records(&*log, (&*store, &name, &writing), Lsn(k.start), target)?;
            if !taken.met {
                return Err(not_reached(target));
            }
            let branch = taken.last.unwrap_or(Lsn(k.through));
            check(branch)?;
            let current = u32::try_from(st.settings.integer(ARCHIVE_TIMELINE)).unwrap_or(1);
            let wall = st.clock.now();
            let lineage = Lineage::after(self.own_ancestry(current)?, (current, branch), wall);
            let next = self.next_timeline(self.copy_archive()?.as_ref(), (current, &lineage))?;
            let (parent, order) = (dir.clone(), order.to_vec());
            let intent = Descriptor { parent, checkpoint: k.through, branch: branch.0, timeline: next, wall, log: name, order };
            versions.intend_restore(dir, &intent)?;
            Ok(CopyReport { checkpoint: Lsn(k.through), branch, records: taken.records, timeline: next })
        })();
        files.checkpointer.taking.leave(hold);
        decided
    }

    /// \[EXTENSION\] Redoes the restore in place of range directory `dir`
    /// of the store `fs` that its intent decided, by this database, of
    /// nothing yet, as the module says (RULES.md D3752). Its own records,
    /// its recovery's and its checkpoint's, are kept in memory, numbered one
    /// by one past `after`, the position before which the page node holds
    /// the range's log. The log's end and every one of them, none let go
    /// by the checkpoint, are returned, with the intent, so the range's log
    /// given them reaches the position the checkpoint holds every record
    /// before. It is closed.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if `fs` is no store, `dir` has no restore decided, or
    /// this database holds files or a log storage; as `open_files` and as
    /// the store fails, the restore then still decided, to be redone.
    pub fn finish_restore_in_place(&self, fs: &Arc<dyn FileSystem>, dir: &Path, after: Lsn) -> Result<(Lsn, KeptRecords, Descriptor)> {
        let versions = fs.versions().ok_or_else(no_store)?;
        let Some(intent) = versions.restore_intent(dir)? else {
            return Err(api(format!("[EXTENSION] RULES.md D3752: no restore of {} is decided", dir.display())));
        };
        if self.files()?.is_some() || self.log_storage_set()?.is_some() {
            return Err(api(
                "[EXTENSION] RULES.md D3752: a restore is finished by a database of nothing yet, with no log storage of its own",
            ));
        }
        versions.rewind(dir, &intent)?;
        let (_, reading) = self.backup_formats()?;
        let part = SeedPart { target: versions.store(), object: intent.log.clone(), upto: None };
        let seed = Arc::new(Seed::new(vec![part], reading, RecoveryTarget::End));
        // Every record is kept, so its group's log, given them all, reaches
        // the position the checkpoint holds every record before.
        let kept = Arc::new(MemoryLog::whole_after(after.max(Lsn(intent.branch))));
        self.set_log_storage(Box::new(SeededLogs::onto(Arc::clone(&seed), Arc::<MemoryLog>::clone(&kept))))?;
        let finished = (|| {
            self.open_files_to(fs, dir, &OpenOptions::default(), Mode::Serve)?;
            if !seed.reached()?.met {
                return Err(not_reached(&RecoveryTarget::End));
            }
            self.restore_began(&intent)?;
            // It is a member of its range's group still, as its page node
            // follows it (RULES.md D3670), recorded before the checkpoint
            // that keeps the record.
            record_member_file(&**fs, dir, MEMBER)?;
            self.checkpoint()?;
            self.close_made()
        })();
        if finished.is_err() {
            // The failure is what is told; the restore stays decided.
            let _ = self.close_made();
        }
        finished?;
        Ok((kept.end(), kept.read_from(Lsn(0)).collect::<Result<KeptRecords>>()?, intent))
    }

    /// Begins the timeline the restore `intent` decided, the database
    /// recovered to its branch. It follows the timeline the branch is on,
    /// which the database's settings name now (RULES.md D1598).
    fn restore_began(&self, intent: &Descriptor) -> Result<()> {
        let at = u32::try_from(self.snapshot()?.settings.integer(ARCHIVE_TIMELINE)).unwrap_or(1);
        let lineage = Lineage::after(self.own_ancestry(at)?, (at, Lsn(intent.branch)), intent.wall);
        self.begin_timeline(intent.timeline, lineage)
    }

    /// \[EXTENSION\] The restore in place of this database decided, if one
    /// is and it is kept on a store (RULES.md D3752).
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if the store cannot be read.
    pub fn restore_decided(&self) -> Result<Option<Descriptor>> {
        let Some(files) = self.files()? else { return Ok(None) };
        let Some(versions) = files.dir.0.versions() else { return Ok(None) };
        versions.restore_intent(&files.dir.1)
    }

    /// \[EXTENSION\] Lets go what a restore in place of this database,
    /// finished, kept: its pin of the checkpoint and its records' object
    /// (RULES.md D3752). Nothing is let go while one is decided.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if the store cannot be read or written.
    pub fn let_go_restore(&self) -> Result<()> {
        let Some(files) = self.files()? else { return Ok(()) };
        let Some(versions) = files.dir.0.versions() else { return Ok(()) };
        versions.let_go_restore(&files.dir.1)
    }

    /// \[EXTENSION\] The position of the last record, past `after` in its
    /// log, that changed this range's own bounds, if one did (RULES.md
    /// D3754, D4190). A hand-off logs each change of them as a record of
    /// no transaction, so any such record is a change.
    ///
    /// # Errors
    ///
    /// As its log cannot be read or a record decoded.
    pub fn bounds_logged_since(&self, after: Lsn) -> Result<Option<Lsn>> {
        let Some(log) = self.snapshot()?.log.clone() else { return Ok(None) };
        let (encodings, types) = self.openers()?;
        let (end, mut last) = (log.end(), None);
        for read in log.read_from(Lsn(after.0.saturating_add(1))) {
            let (at, bytes) = read?;
            if at >= end {
                break;
            }
            if at > after && matches!(sealed::open(&bytes, &encodings, &types)?.change, Change::Ranged(Ranged::Bounds(_))) {
                last = Some(at);
            }
        }
        Ok(last)
    }
}

// Unit tests of the bounds a restore compares (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [EXTENSION] RULES.md D3754, D4190. A range's bounds
    /// logged past a point are a change of them since it, the last one's
    /// position given, and none past the log's end are none.
    #[test]
    fn bounds_logged_past_a_point_are_a_change() {
        use crate::span::{Bounds, Interval};
        let db = Database::new();
        db.set_log(Arc::new(MemoryLog::new())).unwrap();
        let start = Lsn(db.snapshot().unwrap().log.clone().unwrap().end().0.saturating_sub(1));
        db.set_span_bounds(Bounds::serving(1, Interval::every(), (0, 0))).unwrap();
        let first = db.bounds_logged_since(start).unwrap();
        assert!(first.is_some(), "a record of bounds past the start");
        db.set_span_bounds(Bounds::serving(1, Interval::every(), (0, 2))).unwrap();
        let last = db.bounds_logged_since(start).unwrap();
        assert!(last > first, "the last record of bounds");
        assert_eq!(db.bounds_logged_since(last.unwrap()).unwrap(), None, "none past the last");
    }
}
