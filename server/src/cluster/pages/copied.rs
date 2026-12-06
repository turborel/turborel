//! \[EXTENSION\] A copy of a range as of a point, made a range of its own
//! (RULES.md D3730, D3731). CREATE DATABASE COPY on a range's compute node,
//! naming `range` and a number for the copy's directory, has the page node
//! keeping the range make it, by the service request COPY. The copy shares
//! the parent's checkpoint in the store, as a copy of a database on a
//! store does (RULES.md D1539), gets its own group on the log nodes, and is
//! kept by this page node.
//!
//! The page node makes it in the copy's range's space, marked as a restore
//! into a store marks one (RULES.md D3591), so no opener takes it until it
//! is whole. The parent's database, which follows the range, makes the
//! copy there, as of the point, of its kept checkpoint at or before it and
//! the log's records from that checkpoint to it. A database of nothing then
//! opens the copy the first time, recovers it to the point and begins its
//! timeline, with the records it writes of its own kept in memory
//! (`Database::settle_copy_kept`), as a seed's restore keeps its own
//! (RULES.md D3600). The copy's group is made with its log beginning before
//! them and they are appended at their own positions, as a seed's are. The
//! mark is then taken away, and the copy's range is named in the node's
//! CLUSTER.RANGES, so its watch takes it on and opens it as any range.
//!
//! A copy that fails is undone: its group dropped from every log node, its
//! space removed and its pin let go. A copy cut short by a crash leaves its
//! space marked, which no opener takes, and is undone the same way when a
//! copy as its range is asked again of the node that owns it. A copy is
//! made only while its node owns it, so no node undoes another's copy as
//! it is made in a store they share (`owned.rs`, RULES.md D4082). Copies are made one at a time, and
//! only as a range CLUSTER.RANGE_STORES keeps in the parent's store, as
//! the copy's files are the parent's objects (RULES.md D3739).
//!
//! A copy makes a new range, so it is made only as a range no node keeps
//! or makes, checked under the lock every copy takes (`free`), and a node
//! whose certificate binds the range copied alone may ask it (RULES.md
//! D4080). The copy's group is made only if no log node holds it, and its
//! claim must be the group's first. A copy that fails drops the group only
//! if it took that first claim, so a copy that lost a race to another, on
//! this node or another, leaves the other's range as it is (RULES.md
//! D4081).

use std::cell::Cell;
use std::sync::PoisonError;
use std::sync::atomic::Ordering;
use std::time::Instant;

use turborel::backup::seed::RecoveryTarget;
use turborel::db::Database;
use turborel::db::backup::{CopyOptions, CopyReport};
use turborel::disk::io::FileSystem;
use turborel::disk::store::{KeptCheckpoint, space_name};
use turborel::error::{Code, Result, SqlError};
use turborel::log::Log;
use turborel::threads::JobPolicy;
use turborel::value::Value;
use turborel_replication::Lsn;
use turborel_replication::service::{Answer, Copied, CopyPoint, Refusal};

use super::super::client::LogClient;
use super::seeded::{appended, claimed_first};
use super::{MICROS, Open, PageNode, Range, Ranges, range_path, refused};
use crate::settings::cluster::RANGES;

/// An error of a copy of a range.
fn refused(why: &str) -> SqlError {
    SqlError::new(Code::Api, format!("[EXTENSION] RULES.md D3730: {why}"))
}

/// The point a copy as of `point` is recovered to.
fn target_of(point: &CopyPoint) -> RecoveryTarget {
    match point {
        CopyPoint::End => RecoveryTarget::End,
        CopyPoint::Position(at) => RecoveryTarget::Position(Lsn(at.0)),
        CopyPoint::Time(micros) => RecoveryTarget::Time(*micros),
        CopyPoint::Point(name) => RecoveryTarget::Point(name.clone()),
    }
}

impl Ranges {
    /// \[EXTENSION\] The answer to a copy of range `group` as range `to` as
    /// of `point`, as the module says.
    pub(super) fn copy_answer(&self, group: u64, to: u64, point: &CopyPoint) -> Answer {
        match self.copy_range(group, to, point) {
            Ok(made) => Answer::Copied(Copied {
                checkpoint: Lsn(made.checkpoint.0),
                branch: Lsn(made.branch.0),
                records: made.records,
                timeline: made.timeline,
            }),
            Err(e) => Answer::Refused(Refusal::Failed(e.to_string())),
        }
    }

    /// Makes range `to` a copy of range `group` as of `point`, undoing a
    /// copy as `to` cut short first, as the module says.
    fn copy_range(&self, group: u64, to: u64, point: &CopyPoint) -> Result<CopyReport> {
        let _one = self.copying.lock().unwrap_or_else(PoisonError::into_inner);
        let parent = self.range(group).ok_or_else(|| refused(&format!("this page node keeps no range {group}")))?;
        let open = parent.open.get().ok_or_else(|| refused(&format!("range {group} is not open yet")))?;
        self.free(group, to)?;
        if let Some(placing) = &self.placing
            && !placing.together(group, to)?
        {
            return Err(SqlError::new(
                Code::Api,
                format!(
                    "[EXTENSION] RULES.md D3739: CLUSTER.RANGE_STORES keeps range {to} in another store than range {group}, whose pages a copy shares, so name both in one set to copy it"
                ),
            ));
        }
        // [EXTENSION] RULES.md D4082. The copy is made only while this
        // node owns it, so what it undoes as cut short is its own.
        self.own_copy(to)?;
        let made = self.copy_owned(&parent, open, to, point);
        #[cfg(test)]
        if made.as_ref().is_err_and(cut::is_cut) {
            return made;
        }
        // A copy made or given up lets its ownership go. One not let go
        // stays this node's, taken again as the copy is asked again.
        let _ = self.disown_copy(to);
        made
    }

    /// Makes range `to` a copy of `parent`, open as `open`, as of `point`,
    /// the node owning it, undoing a copy as `to` cut short first, as the
    /// module says.
    fn copy_owned(&self, parent: &Range, open: &Open, to: u64, point: &CopyPoint) -> Result<CopyReport> {
        let clients = self.clients.get().ok_or_else(|| refused("the page node makes no client of a range"))?;
        let client = clients(to);
        let fs = self.store_fs()?;
        self.ready(open, (&client, to), &fs)?;
        self.replayed_through(parent, open)?;
        let first = Cell::new(false);
        match self.copy_into(open, (&client, to, &first), &fs, &target_of(point)) {
            Ok(made) => {
                self.name_range(to)?;
                Ok(made)
            }
            Err(e) => {
                #[cfg(test)]
                if cut::is_cut(&e) {
                    return Err(e);
                }
                // The failure is what is told; the copy goes, or is undone
                // when asked again. Its group goes only if its claim was
                // the group's first, as another's is not its to drop.
                let _ = if first.get() { self.undo(open, (&client, to), &fs) } else { self.remove_copy(open, to, &fs) };
                Err(e)
            }
        }
    }

    /// Refuses a copy of range `group` as range `to` unless `to` is a new
    /// range, so not range 0, `group` itself, a range this node keeps or
    /// its CLUSTER.RANGES names, one CLUSTER.DROP_RANGES names or one being
    /// dropped. It is called under the lock every copy takes, which a copy
    /// holds until it names its range, so of two copies as one range the
    /// second finds the first's (RULES.md D4080).
    fn free(&self, group: u64, to: u64) -> Result<()> {
        if to == 0 {
            return Err(refused("range 0 is no range, as ranges are numbered from 1"));
        }
        if to == group || self.range(to).is_some() {
            return Err(refused(&format!("range {to} is kept by this page node already")));
        }
        let named = self.node.get().map(super::super::kept_ranges).transpose()?.unwrap_or_default();
        if named.contains(&to) {
            return Err(refused(&format!("range {to} is named by CLUSTER.RANGES, so this page node makes it")));
        }
        if let Some(db) = self.node.get()
            && super::super::dropped_ranges(db)?.contains(&to)
        {
            return Err(refused(&format!("range {to} is named by CLUSTER.DROP_RANGES")));
        }
        if self.drops_unfinished()?.contains(&to) {
            return Err(refused(&format!("range {to} is being dropped (RULES.md D3981)")));
        }
        Ok(())
    }

    /// Waits for `parent`'s database, `open`, to replay every record its
    /// group has committed, so a copy as of the end holds every commit
    /// answered before the copy was asked. A position committed past the
    /// last record replayed may be a claim, no record of the database's, so
    /// it is replayed through once a read past it finds nothing. A node
    /// stepped by hand replays as it is stepped.
    pub(super) fn replayed_through(&self, parent: &Range, open: &Open) -> Result<()> {
        let through = open.log.committed().0;
        let began = Instant::now();
        if self.manual {
            return Ok(());
        }
        loop {
            let replayed = open.replayed.load(Ordering::Acquire);
            if replayed >= through {
                return Ok(());
            }
            let (committed, records) = parent.client.read(Lsn(replayed.saturating_add(1)), 1)?;
            if records.is_empty() && committed.0 >= through && open.replayed.load(Ordering::Acquire) == replayed {
                return Ok(());
            }
            // As long as a node waits for most log nodes, as the parent's
            // replay is the log nodes' answers (RULES.md D3923).
            if began.elapsed() > self.config.log_wait {
                return Err(refused(&format!("the range has not replayed its log through position {through} yet")));
            }
            std::thread::sleep(self.config.tick);
        }
    }

    /// Readies range `to` to be made a copy: refused if it is there whole,
    /// in the log nodes or the store, and undone first if a copy as it was
    /// cut short, its space still marked.
    fn ready(&self, open: &Open, (client, to): (&LogClient, u64), fs: &std::sync::Arc<dyn FileSystem>) -> Result<()> {
        let statuses = client.statuses();
        if statuses.values().any(Result::is_err) {
            return Err(refused(&format!("the log nodes do not all answer, so range {to} is not made")));
        }
        let path = range_path(to);
        let versions = fs.versions().ok_or_else(|| refused("the store keeps no versions"))?;
        if versions.restoring(&path)? {
            return self.undo(open, (client, to), fs);
        }
        if statuses.values().any(|s| s.as_ref().is_ok_and(|s| s.known)) || fs.exists(&path)? {
            return Err(refused(&format!("range {to} is there already, so no copy is made as it")));
        }
        Ok(())
    }

    /// Makes range `to` a copy of `open`'s range in `fs` as of `target`,
    /// through `client`, as the module says. `first_claim` is set once the
    /// copy's claim is its group's first, so a failure after drops the
    /// group it made.
    fn copy_into(
        &self,
        open: &Open,
        (client, to, first_claim): (&LogClient, u64, &Cell<bool>),
        fs: &std::sync::Arc<dyn FileSystem>,
        target: &RecoveryTarget,
    ) -> Result<CopyReport> {
        let path = range_path(to);
        let versions = fs.versions().ok_or_else(|| refused("the store keeps no versions"))?;
        versions.begin_restore(&path)?;
        let made = open.db.create_copy(&CopyOptions { dir: path.clone(), target: target.clone() })?;
        #[cfg(test)]
        cut::point(to, cut::Step::Branched)?;
        let db = Database::new();
        if self.manual {
            db.set_job_policy(JobPolicy::Manual)?;
        }
        let (end, records) = db.settle_copy_kept(fs, &path)?;
        #[cfg(test)]
        cut::point(to, cut::Step::Settled)?;
        let first = records.first().map_or(end.0, |(at, _)| at.0);
        #[cfg(test)]
        cut::meanwhile(to);
        // A group a log node holds now was made by another copy since the
        // copy was readied, and is left to it.
        if client.statuses().values().any(|s| s.as_ref().is_ok_and(|s| s.known)) {
            return Err(refused(&format!("range {to} was made by another copy meanwhile, so no copy is made as it")));
        }
        let claim = claimed_first(client, to, first, &records)?;
        first_claim.set(true);
        appended(client, claim, first, &records)?;
        #[cfg(test)]
        cut::point(to, cut::Step::Logged)?;
        versions.end_restore(&path)?;
        Ok(made)
    }

    /// Undoes a copy as range `to`, made or cut short: its group dropped
    /// from every log node, and its space removed, its pin let go if its
    /// parent is `open`'s range or another this node keeps open.
    fn undo(&self, open: &Open, (client, to): (&LogClient, u64), fs: &std::sync::Arc<dyn FileSystem>) -> Result<()> {
        if !client.drop_group()? {
            return Err(refused(&format!("the log nodes do not all answer, so a copy as range {to} cut short is not undone yet")));
        }
        self.remove_copy(open, to, fs)
    }

    /// Removes the space of a copy as range `to`, made or cut short, its
    /// pin let go if its parent is `open`'s range or another this node
    /// keeps open, and leaves its group as it is.
    fn remove_copy(&self, open: &Open, to: u64, fs: &std::sync::Arc<dyn FileSystem>) -> Result<()> {
        let path = range_path(to);
        let versions = fs.versions().ok_or_else(|| refused("the store keeps no versions"))?;
        let parent = versions.copy_of(&path)?.map(|of| of.descriptor.parent);
        let parent_fs = parent.as_ref().and_then(|dir| {
            let of = |o: &Open| o.spaces.first() == Some(&space_name(dir));
            if of(open) {
                return Some(std::sync::Arc::clone(&open.fs));
            }
            self.all().iter().filter_map(|r| r.open.get()).find(|o| of(o)).map(|o| std::sync::Arc::clone(&o.fs))
        });
        if let (Some(parent), Some(parent_fs)) = (parent, parent_fs) {
            let parent_versions = parent_fs.versions().ok_or_else(|| refused("the store keeps no versions"))?;
            return parent_versions.drop_copy(&parent, &path);
        }
        // With no parent kept here, the space alone goes, as the next copy's
        // mark would remove it.
        if fs.exists(&path)? { fs.remove_tree(&path) } else { Ok(()) }
    }

    /// Takes on range `to` and names it in the node's CLUSTER.RANGES, so it
    /// is kept while the node runs and its watch leaves it.
    fn name_range(&self, to: u64) -> Result<()> {
        let (Some(db), Some(me)) = (self.node.get(), self.me.upgrade()) else { return Ok(()) };
        let mut named = super::super::kept_ranges(db)?;
        if !named.contains(&to) {
            named.push(to);
        }
        let text: Vec<String> = named.iter().map(u64::to_string).collect();
        db.set_setting(RANGES, &Value::Char(text.join(",").into()))?;
        PageNode { ranges: me, hub: None }.keep(db, to, None)
    }
}

/// A copy of a range cut short at a step, as a crash there leaves it, as a
/// test cuts it (RULES.md D3731).
/// The floor of a range whose store keeps checkpoints `held` and whose
/// keep is `keep` seconds: the start of the oldest taken within the keep
/// of the newest, so a checkpoint kept past it only for a copy holds no
/// record on the log nodes, as the copy needs none (RULES.md D3734). Zero
/// if none is kept.
pub(crate) fn floor_of(held: &[KeptCheckpoint], keep: u64) -> u64 {
    let newest = held.iter().map(|k| k.taken).max().unwrap_or(0);
    let since = newest.saturating_sub(i64::try_from(keep).unwrap_or(i64::MAX).saturating_mul(MICROS));
    held.iter().filter(|k| k.taken >= since).map(|k| k.start).min().unwrap_or(0)
}

#[cfg(test)]
pub(crate) mod cut {
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    use turborel::error::{Code, Result, SqlError};

    /// Where a copy is cut short.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) enum Step {
        /// Once the parent made the copy in the store.
        Branched,
        /// Once the copy was opened the first time and settled.
        Settled,
        /// Once its group holds its records, before its mark goes.
        Logged,
    }

    /// The copies to cut short, by the range each is made as.
    static CUTS: Mutex<BTreeMap<u64, Step>> = Mutex::new(BTreeMap::new());

    /// What a copy cut short says.
    const CUT: &str = "cut short as a crash would";

    /// What is done of each copy, by the range it is made as, once it is
    /// settled and before its group is made.
    type Meanwhile = Box<dyn FnOnce() + Send>;
    /// The copies another node races, by the range each is made as.
    static MEANWHILE: Mutex<BTreeMap<u64, Meanwhile>> = Mutex::new(BTreeMap::new());

    /// Has `done` run once the next copy as range `range` is settled and
    /// before its group is made, as another node making the range in that
    /// moment does.
    pub(crate) fn racing(range: u64, done: impl FnOnce() + Send + 'static) {
        MEANWHILE.lock().unwrap().insert(range, Box::new(done));
    }

    /// Runs what `racing` gave of the copy as range `range`, once.
    pub(super) fn meanwhile(range: u64) {
        let done = MEANWHILE.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&range);
        if let Some(done) = done {
            done();
        }
    }

    /// Cuts the next copy as range `range` short at `step`.
    pub(crate) fn at(range: u64, step: Step) {
        CUTS.lock().unwrap().insert(range, step);
    }

    /// Fails as a crash at `step` of the copy as range `range` would, once,
    /// if it is to be cut there.
    pub(super) fn point(range: u64, step: Step) -> Result<()> {
        let mut cuts = CUTS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if cuts.get(&range) == Some(&step) {
            cuts.remove(&range);
            return Err(SqlError::new(Code::Io, format!("[EXTENSION] RULES.md D3731: the copy as range {range} was {CUT}")));
        }
        Ok(())
    }

    /// Whether `e` is a copy cut short so, whose state is left as a crash
    /// leaves it.
    pub(super) fn is_cut(e: &SqlError) -> bool {
        e.msg.contains(CUT)
    }
}

/// The checkpoints of range `range` its store keeps, as `open` holds it.
pub(crate) fn kept(open: &Open, range: u64) -> Result<Vec<KeptCheckpoint>> {
    let versions = open.fs.versions().ok_or_else(|| refused("the range's file system keeps no versions"))?;
    versions.checkpoints(&range_path(range))
}
