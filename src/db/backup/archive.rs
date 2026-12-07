//! \[EXTENSION\] The archiving of the log (RULES.md D163). The job
//! `turborel-archive`, run as JOBS.POLICY says, reads the log's records
//! after the last archived, by `Log::read_from`, so whatever the `Log`. It
//! archives them a segment an object under the database's timeline
//! (`backup/timeline.rs`). A segment is written once ARCHIVE.SEGMENT_BYTES
//! are gathered, or once a record has waited ARCHIVE.TIMEOUT_MS. Only
//! durable records are archived, the log synced through the last before
//! its segment is written. While ARCHIVE.MODE is ON a checkpoint truncates the log only
//! before the last record archived (`Floor`), and before nothing until the
//! archiver has found how far the archive goes. A segment older than
//! ARCHIVE.RETENTION_SECONDS, whose records the newest backup does not
//! need, is removed.
//!
//! As it first archives into an archive, the database claims its timeline
//! there by the history its own history says the timeline began with
//! (RULES.md D1597). So two databases restored with no archive named,
//! each taking the timeline after the backup's, never archive under one
//! number. One finds the other's history and archives nothing. Only a
//! restore or a copy begins a timeline, recording its lineage first, so
//! SET DATABASE refuses ARCHIVE.TIMELINE.
//!
//! The job keeps refusing a timeline taken, a round each, and tells it
//! once as an event, until it is no longer refused or another timeline is
//! refused (RULES.md D1615). INFORMATION_SCHEMA.ARCHIVE_STATUS shows it.
//! A database promoted forgets where its archive stood, so it lists the
//! archive and claims its timeline again before it archives (RULES.md
//! D1599).

mod stopping;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::Backups;
use crate::backup::history::{BackupState, Entry, SegmentEntry, began};
use crate::backup::object::{ObjectOut, Writing};
use crate::backup::timeline::{ARCHIVE_TIMELINE_TAKEN, Lineage, claim_archived, segment_name, segments};
use crate::backup::{BackupTarget, POSITION_BYTES};
use crate::bytes::Put;
use crate::db::{Database, api};
use crate::diagnostics::Event;
use crate::error::{Code, Result, SqlError};
use crate::log::{Log, Lsn};
use crate::settings::{
    ARCHIVE_MODE, ARCHIVE_RETENTION_SECONDS, ARCHIVE_SEGMENT_BYTES, ARCHIVE_TARGET, ARCHIVE_TIMELINE, ARCHIVE_TIMEOUT_MS,
};
use crate::sync::lock;
use crate::value::{Decimal, Value};

/// \[EXTENSION\] The least wait between the archiver's rounds while
/// ARCHIVE.MODE is ON. It is a tenth of a second, so ARCHIVE.TIMEOUT_MS 0
/// does not spin.
const LEAST_WAIT: Duration = Duration::from_millis(100);

/// \[EXTENSION\] Microseconds in a second, for ARCHIVE.RETENTION_SECONDS.
const MICROS: i64 = 1_000_000;

/// Where the archiver stands, so the archive it writes to and how far.
#[derive(Default)]
pub(super) struct Archiver {
    location: String,
    timeline: u32,
    target: Option<Arc<dyn BackupTarget>>,
    /// Whether the archive was listed, so `archived` is known.
    listed: bool,
    /// The last record archived, if any.
    archived: Option<Lsn>,
    /// Since when records have waited to be archived.
    waiting: Option<Instant>,
    /// The timeline its last round was refused as another lineage's
    /// (SQLSTATE TBB03), told once.
    taken: Option<u32>,
}

/// What the archiver's settings say.
struct Asked {
    location: String,
    timeline: u32,
    segment: u64,
    timeout: Duration,
    force: bool,
}

/// The archive job's work. It is a round, then another as ARCHIVE.TIMEOUT_MS
/// says, while ARCHIVE.MODE is ON. A round refused as its timeline is
/// another lineage's was told once already, so it is not the job's
/// failure, which would be told again each round (RULES.md D1615).
pub(in crate::db) fn archived(db: &Database) -> Result<Option<Duration>> {
    let Some(asked) = db.archive_asked(false)? else { return Ok(None) };
    let again = Some(asked.timeout.max(LEAST_WAIT));
    let failed = db.archive_told(&asked).err().filter(|e| e.state != Some(ARCHIVE_TIMELINE_TAKEN));
    failed.map_or(Ok(again), Err)
}

impl Backups {
    /// \[EXTENSION\] Where the archiver stands, as ARCHIVE_STATUS shows it.
    /// That is the timeline its last round was refused as another
    /// lineage's, if it was, and the last record archived, once it listed
    /// the archive (RULES.md D1615).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a lock is poisoned.
    pub(crate) fn archiver_stands(&self) -> Result<(Option<u32>, Option<Lsn>)> {
        let state = lock(&self.archiver)?;
        Ok((state.taken, state.archived.filter(|_| state.listed)))
    }
}

impl Database {
    /// What the settings ask of the archiver, if it is to run. It runs while
    /// ARCHIVE.MODE is ON and the database is kept in files and serving.
    /// Else the floor is freed.
    fn archive_asked(&self, force: bool) -> Result<Option<Asked>> {
        let st = self.snapshot()?;
        let Some(files) = self.files()? else { return Ok(None) };
        if !crate::backup::decide::archiving((st.settings.is_on(ARCHIVE_MODE), st.tx.held().is_some())) {
            files.archived.free();
            return Ok(None);
        }
        files.archived.hold_all();
        let location = st.settings.word(ARCHIVE_TARGET).to_owned();
        if location.is_empty() {
            return Err(api("[EXTENSION] RULES.md D163: ARCHIVE.MODE is ON, and ARCHIVE.TARGET names no target"));
        }
        let timeline = u32::try_from(st.settings.integer(ARCHIVE_TIMELINE)).unwrap_or(1);
        let segment = u64::try_from(st.settings.integer(ARCHIVE_SEGMENT_BYTES)).unwrap_or(u64::MAX);
        let timeout = Duration::from_millis(u64::try_from(st.settings.integer(ARCHIVE_TIMEOUT_MS)).unwrap_or(u64::MAX));
        Ok(Some(Asked { location, timeline, segment, timeout, force }))
    }

    /// \[EXTENSION\] Archives now every durable record not yet archived,
    /// whatever ARCHIVE.SEGMENT_BYTES and ARCHIVE.TIMEOUT_MS say (RULES.md
    /// D163). Returns the last record archived, if any.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if ARCHIVE.MODE is OFF or ARCHIVE.TARGET empty, or the
    /// archive holds records of this timeline past the log's end, as of
    /// another database. SQLCODE -910 (SQLSTATE TBB03) if the archive holds
    /// this timeline of another lineage (RULES.md D1597). Else as the log or
    /// the target fails.
    pub fn archive_now(&self) -> Result<Option<Lsn>> {
        let asked = self
            .archive_asked(true)?
            .ok_or_else(|| api("[EXTENSION] RULES.md D163: the log is archived only while ARCHIVE.MODE is ON and the database serves"))?;
        self.archive_told(&asked)
    }

    /// A round, as `archive_round`. A refusal as its timeline is another
    /// lineage's is told once as an event, until the timeline refused
    /// changes or a round is not refused (RULES.md D1615).
    fn archive_told(&self, asked: &Asked) -> Result<Option<Lsn>> {
        let round = self.archive_round(asked);
        let refused = round.as_ref().err().filter(|e| e.state == Some(ARCHIVE_TIMELINE_TAKEN));
        let taken = refused.map(|_| asked.timeline);
        let before = std::mem::replace(&mut lock(&self.backups().archiver)?.taken, taken);
        if let Some(e) = refused.filter(|_| before != taken) {
            self.emit(&Event::Failed(e.clone()));
        }
        round
    }

    /// \[EXTENSION\] Refuses the setting `name` set, reset or given a
    /// default by hand, with `code`, if it is ARCHIVE.TIMELINE. Only a
    /// restore or a copy begins a timeline, its lineage recorded first so
    /// the archive is claimed by it (RULES.md D1597).
    ///
    /// # Errors
    ///
    /// `code` if it is ARCHIVE.TIMELINE; SQLCODE -910 if the database is
    /// closed.
    pub(in crate::db) fn timeline_refused(&self, name: &str, code: Code) -> Result<()> {
        if self.snapshot()?.settings.key(name) == Some(ARCHIVE_TIMELINE) {
            return Err(SqlError::new(
                code,
                "[EXTENSION] RULES.md D1597: ARCHIVE.TIMELINE is begun by a restore or a copy, which claims it in the archive; restore the database to begin a new timeline",
            ));
        }
        Ok(())
    }

    /// Forgets where the archive stood, as the database is promoted. It
    /// served no archiving while it followed, and another member may have
    /// archived meanwhile. So its next round lists the archive and claims
    /// its timeline again (RULES.md D1599).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a lock is poisoned.
    pub(in crate::db) fn archive_forgotten(&self) -> Result<()> {
        *lock(&self.backups().archiver)? = Archiver::default();
        Ok(())
    }

    /// Begins `timeline` of `lineage`, as a restore or a copy does. The
    /// lineage is recorded first, so no archiving goes unclaimed, and the
    /// timeline is then set (RULES.md D1597, D1598).
    ///
    /// # Errors
    ///
    /// As `record_history` and `set_setting`.
    pub(super) fn begin_timeline(&self, timeline: u32, lineage: Lineage) -> Result<()> {
        self.record_history(Entry::Began { timeline, ancestors: lineage.ancestors, wall: lineage.began })?;
        let value = Value::Exact(Decimal::new(i128::from(timeline), 0));
        self.change(|st| st.define_setting("ARCHIVE.TIMELINE", Some(&value)))?;
        self.emit(&Event::SettingChanged { name: "ARCHIVE.TIMELINE".to_owned(), value: Some(value) });
        self.apply_settings()
    }

    /// The archive's target and the last record archived to it, found by
    /// listing it if the settings changed or it was never listed.
    fn archive_place(&self, asked: &Asked, log: &dyn Log) -> Result<(Arc<dyn BackupTarget>, Option<Lsn>)> {
        let known = lock(&self.backups().archiver)?;
        let moved = (&known.location, known.timeline) != (&asked.location, asked.timeline);
        if let (false, true, Some(target)) = (moved, known.listed, known.target.clone()) {
            return Ok((target, known.archived));
        }
        drop(known);
        let target = self.open_target(&asked.location)?;
        self.claim_timeline(&target, asked.timeline)?;
        let archived = segments(&*target, asked.timeline)?.last().map(|s| s.last);
        if archived.is_some_and(|last| last >= log.end()) {
            return Err(api(format!(
                "[EXTENSION] RULES.md D165: the archive at {} holds records of timeline {} past this database's log, as of another database: archiving waits",
                asked.location, asked.timeline
            )));
        }
        let mut state = lock(&self.backups().archiver)?;
        *state = Archiver {
            location: asked.location.clone(),
            timeline: asked.timeline,
            target: Some(Arc::clone(&target)),
            listed: true,
            archived,
            waiting: None,
            taken: None,
        };
        Ok((target, archived))
    }

    /// Claims `timeline` in the archive `target`, as the module says. A
    /// timeline this database's history never saw begin, the first or one
    /// set by hand, is not claimed.
    fn claim_timeline(&self, target: &Arc<dyn BackupTarget>, timeline: u32) -> Result<()> {
        let Some(lineage) = began(&self.backup_history()?, timeline) else { return Ok(()) };
        let (writing, reading) = self.backup_formats()?;
        claim_archived(target, (timeline, &lineage), (&writing, &reading))
    }

    /// A round of the archiver, as the module says. Rounds take turns, so
    /// `archive_now` and the job never read the same last archived.
    fn archive_round(&self, asked: &Asked) -> Result<Option<Lsn>> {
        let _turn = self.backups().rounds.take()?;
        let log = self.snapshot()?.log.clone().ok_or_else(|| api("[EXTENSION] a database kept in files has a log"))?;
        let (target, archived) = self.archive_place(asked, &*log)?;
        if let Some(files) = self.files()? {
            files.archived.hold_from(archived.unwrap_or_default());
        }
        let end = log.end();
        let mut gathered: Vec<(Lsn, Vec<u8>)> = Vec::new();
        let mut bytes = 0_u64;
        let mut last = archived;
        for read in records_after(&*log, archived) {
            let (at, record) = read?;
            if at >= end {
                break;
            }
            bytes = bytes.saturating_add(u64::try_from(record.len()).unwrap_or(u64::MAX));
            gathered.push((at, record));
            if bytes >= asked.segment {
                last = Some(self.archive_segment(&*target, asked, &*log, std::mem::take(&mut gathered))?);
                bytes = 0;
            }
        }
        if gathered.is_empty() {
            lock(&self.backups().archiver)?.waiting = None;
        } else if self.waited(asked)? {
            last = Some(self.archive_segment(&*target, asked, &*log, gathered)?);
        }
        self.retain(&*target, asked)?;
        Ok(last)
    }

    /// Whether records gathered have waited long enough to be archived
    /// short of a segment's bytes. They have if asked to, or once
    /// ARCHIVE.TIMEOUT_MS passed since they were first found waiting.
    fn waited(&self, asked: &Asked) -> Result<bool> {
        let mut state = lock(&self.backups().archiver)?;
        let since = *state.waiting.get_or_insert_with(Instant::now);
        Ok(crate::backup::decide::waited_enough(asked.force, since.elapsed(), asked.timeout))
    }

    /// Archives `records`, synced first, as a segment. Returns its last
    /// record.
    fn archive_segment(&self, target: &dyn BackupTarget, asked: &Asked, log: &dyn Log, records: Vec<(Lsn, Vec<u8>)>) -> Result<Lsn> {
        let (Some(&(first, _)), Some(&(last, _))) = (records.first(), records.last()) else {
            return Err(api("[EXTENSION] a segment holds a record"));
        };
        log.sync(last)?;
        let (writing, _): (Writing, _) = self.backup_formats()?;
        let mut object = ObjectOut::begin(target, &segment_name(asked.timeline, first, last), &writing)?;
        for (at, record) in records {
            let mut payload = Vec::with_capacity(record.len().saturating_add(POSITION_BYTES));
            payload.put_u64(at.0);
            payload.extend_from_slice(&record);
            object.block(&payload)?;
        }
        let bytes = object.finish()?;
        {
            let mut state = lock(&self.backups().archiver)?;
            state.archived = Some(last);
            state.waiting = None;
        }
        if let Some(files) = self.files()? {
            files.archived.hold_from(last);
        }
        let wall = self.snapshot()?.clock.now();
        self.record_history(Entry::Archived(SegmentEntry {
            location: asked.location.clone(),
            timeline: asked.timeline,
            first,
            last,
            bytes,
            wall,
        }))?;
        Ok(last)
    }

    /// Removes the segments of `target` past ARCHIVE.RETENTION_SECONDS
    /// whose records the newest backup completed does not need. A retention
    /// of 0 keeps every segment.
    fn retain(&self, target: &dyn BackupTarget, asked: &Asked) -> Result<()> {
        let st = self.snapshot()?;
        let seconds = i64::try_from(st.settings.integer(ARCHIVE_RETENTION_SECONDS)).unwrap_or(i64::MAX);
        if seconds == 0 {
            return Ok(());
        }
        let cutoff = st.clock.now().saturating_sub(seconds.saturating_mul(MICROS));
        let history = self.backup_history()?;
        let needed = history.iter().filter_map(newest_from).max().unwrap_or_default();
        let mut when: BTreeMap<String, i64> = BTreeMap::new();
        for (name, wall) in history.iter().filter_map(|e| archived_when(e, &asked.location)) {
            when.entry(name).or_insert(wall);
        }
        for segment in segments(target, asked.timeline)? {
            let archived_at = when.get(&segment.name).copied();
            if crate::backup::decide::segment_expired(archived_at, cutoff, (segment.last, needed)) {
                target.remove(&segment.name)?;
                let removed = SegmentEntry {
                    location: asked.location.clone(),
                    timeline: segment.timeline,
                    first: segment.first,
                    last: segment.last,
                    bytes: 0,
                    wall: st.clock.now(),
                };
                self.record_history(Entry::Removed(removed))?;
            }
        }
        Ok(())
    }

    /// Takes the archiver's settings as they are. The floor is held or
    /// freed, and the job is asked for while ARCHIVE.MODE is ON.
    pub(in crate::db) fn archive_settings_applied(&self) -> Result<()> {
        let st = self.snapshot()?;
        let Some(files) = self.files()? else { return Ok(()) };
        if crate::backup::decide::archiving((st.settings.is_on(ARCHIVE_MODE), st.tx.held().is_some())) {
            files.archived.hold_all();
            self.request_archive(Duration::ZERO);
        } else {
            files.archived.free();
        }
        Ok(())
    }

    /// \[EXTENSION\] (RULES.md D1487) The bytes of `log`'s records the
    /// archiver has still to archive, as SERVER's ARCHIVE_PENDING_BYTES
    /// shows them. They are those after the last record archived through
    /// the log's end, or every record kept while none is archived yet. It
    /// is none while archiving is off, or until the archiver has found how
    /// far the archive goes.
    pub(in crate::db) fn archive_pending(&self, log: &dyn Log) -> Option<u64> {
        let files = self.files().ok().flatten()?;
        if !files.archived.holds() {
            return None;
        }
        let state = lock(&self.backups().archiver).ok()?;
        let (listed, archived) = (state.listed, state.archived);
        drop(state);
        let end = log.end();
        let Some(last) = archived.filter(|_| listed) else { return listed.then(|| log.bytes_between(Lsn(0), end)) };
        // The last archived is the floor's first, kept, but not pending. The
        // pending begin at the record after it, whatever the log's layout.
        let next = log.read_from(last).filter_map(Result::ok).map(|(at, _)| at).find(|&at| at > last);
        Some(next.map_or(0, |from| log.bytes_between(from, end)))
    }
}

/// The position recovery of a completed backup in `entry` reads from.
fn newest_from(entry: &Entry) -> Option<Lsn> {
    match entry {
        Entry::Backup(b) => (b.state == BackupState::Completed).then_some(b.from),
        Entry::Archived(_) | Entry::Removed(_) | Entry::Point { .. } | Entry::Restored { .. } | Entry::Began { .. } => None,
    }
}

/// The segment of the archive at `location` that `entry` records
/// archived, and when, if it records one.
fn archived_when(entry: &Entry, location: &str) -> Option<(String, i64)> {
    match entry {
        Entry::Archived(s) => (s.location == location).then(|| (segment_name(s.timeline, s.first, s.last), s.wall)),
        Entry::Backup(_) | Entry::Removed(_) | Entry::Point { .. } | Entry::Restored { .. } | Entry::Began { .. } => None,
    }
}

/// The records of `log` after `archived`. They are read from it, which the
/// floor keeps, or from the start if the log was truncated past it. Each
/// record before or at it is passed over.
fn records_after(log: &dyn Log, archived: Option<Lsn>) -> Box<dyn Iterator<Item = Result<(Lsn, Vec<u8>)>> + '_> {
    let Some(from) = archived else { return log.read_from(Lsn(0)) };
    let mut at_last = log.read_from(from).peekable();
    let found = at_last.peek().and_then(|r| r.as_ref().ok()).is_some_and(|(at, _)| *at == from);
    let records: Box<dyn Iterator<Item = Result<(Lsn, Vec<u8>)>> + '_> = if found { Box::new(at_last) } else { log.read_from(Lsn(0)) };
    Box::new(records.filter(move |r| r.as_ref().map_or(true, |(at, _)| *at > from)))
}
