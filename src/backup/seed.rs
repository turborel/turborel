//! \[EXTENSION\] Point-in-time recovery as crash recovery over a seeded log
//! (RULES.md D164). A restored database is opened with a log that serves
//! first the records of its backup and of the archive, each with the
//! position it had, up to the recovery target, then a new file log whose
//! first segment is numbered past them. Recovery reads it as it reads any
//! log, so a restore replays nothing in a way of its own. Transactions
//! committed before the target are present, the others undone, as after a
//! crash there.
//!
//! The first part is the backup's own log. The backup's files were copied
//! while the database served, so they are whole only with every record of
//! that log replayed. A target met before its last record is not met, and
//! the restore is refused (RULES.md D1591). So a target before the backup
//! is never taken as met by a recovery that served none of what it asked.
//!
//! The seed is let go once a checkpoint truncates the log past it, so the
//! restored database's log is then its file log alone.

use std::sync::{Arc, Mutex};

use super::object::{ObjectIn, Reading};
use super::target::BackupTarget;
use crate::bytes::Reader;
use crate::error::Result;
use crate::log::Lsn;
use crate::log::record::marks::{commit_wall, point_name};
use crate::sync::lock;

/// \[EXTENSION\] Where recovery from a backup stops (RULES.md D164).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoveryTarget {
    /// After the last record there is.
    End,
    /// After the record at this position, or the last before it.
    Position(Lsn),
    /// Before the first commit after this instant, microseconds from
    /// 1970-01-01 00:00 UTC.
    Time(i64),
    /// After the restore point of this name.
    Point(String),
}

/// \[EXTENSION\] One object of records on the path to the target. It names
/// its target and its object, and for a timeline's ancestor its last
/// position on the path (RULES.md D165). A seed's first part is the
/// records its base's files need whole, as the module says.
#[derive(Clone)]
pub struct SeedPart {
    /// Where it is.
    pub target: Arc<dyn BackupTarget>,
    /// Its object, a backup's log or an archived segment.
    pub object: String,
    /// The last position of it on the path, if not every one.
    pub upto: Option<Lsn>,
}

/// \[EXTENSION\] How far a seed's records went, as recovery read them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Reached {
    /// The last record's position served.
    pub last: Lsn,
    /// Whether the target was met. A record past it or at it meets it, and
    /// so does the records' end for `End` and `Time`, but never before the
    /// first part's last record (RULES.md D1591).
    pub met: bool,
    /// The records served.
    pub records: u64,
}

/// \[EXTENSION\] The records a restored database is recovered with, as the
/// module's documentation says.
pub struct Seed {
    parts: Vec<SeedPart>,
    reading: Reading,
    stop: RecoveryTarget,
    reached: Mutex<Reached>,
}

impl Seed {
    /// The seed of `parts`, in order, read with `reading`, stopped at
    /// `stop`.
    pub fn new(parts: Vec<SeedPart>, reading: Reading, stop: RecoveryTarget) -> Seed {
        Seed { parts, reading, stop, reached: Mutex::new(Reached::default()) }
    }

    /// How far its records went the last time they were read.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if a thread panicked while recording it.
    pub fn reached(&self) -> Result<Reached> {
        Ok(*lock(&self.reached)?)
    }

    /// \[EXTENSION\] How far its records go, read through once and served
    /// to no one, as recovery will read them (RULES.md D1593). A restore
    /// knows so whether its target is met, and where its timeline
    /// branches, before it does any work. What `reached` reports is then
    /// cleared, for recovery's reading.
    ///
    /// # Errors
    ///
    /// As reading the parts fails. SQLCODE -910 if a thread panicked while
    /// recording how far they went.
    pub fn scan(seed: &Arc<Seed>) -> Result<Reached> {
        for read in SeedRecords::new(Arc::clone(seed), Lsn(u64::MAX)) {
            read?;
        }
        let mut held = lock(&seed.reached)?;
        let reached = *held;
        *held = Reached::default();
        Ok(reached)
    }
}

/// A record of a backup's log or an archived segment, its position and
/// then its bytes.
fn record(payload: &[u8], object: &str) -> Result<(Lsn, Vec<u8>)> {
    let mut r = Reader::new(payload, "an archived record");
    let at = r.u64().map_err(|e| super::damaged(object, &e.msg))?;
    Ok((Lsn(at), r.rest().to_vec()))
}

/// What a record does to the reading of a seed, or to the records a copy
/// of a database takes of its parent's (`db/backup/copies.rs`).
pub(crate) enum Step {
    /// Served.
    Serve,
    /// Served, and the target met after it.
    ServeLast,
    /// Not served, as the target is met before it.
    Stop,
}

/// What record `bytes` at `at` is to target `stop`.
pub(crate) fn step(stop: &RecoveryTarget, at: Lsn, bytes: &[u8]) -> Step {
    match stop {
        RecoveryTarget::End => Step::Serve,
        RecoveryTarget::Position(p) => match at.cmp(p) {
            std::cmp::Ordering::Less => Step::Serve,
            std::cmp::Ordering::Equal => Step::ServeLast,
            std::cmp::Ordering::Greater => Step::Stop,
        },
        RecoveryTarget::Time(t) => {
            if commit_wall(bytes).is_some_and(|wall| wall > *t) {
                Step::Stop
            } else {
                Step::Serve
            }
        }
        RecoveryTarget::Point(name) => {
            if point_name(bytes).as_deref() == Some(name.as_str()) {
                Step::ServeLast
            } else {
                Step::Serve
            }
        }
    }
}

/// The records of a seed from `from` on.
pub(crate) struct SeedRecords {
    seed: Arc<Seed>,
    from: Lsn,
    part: usize,
    current: Option<ObjectIn>,
    done: bool,
    /// Whether the target was met at the last record served, a record of
    /// the first part, so it holds only if no record of that part follows.
    pending: bool,
    reached: Reached,
}

impl SeedRecords {
    /// The records of `seed` from `from` on.
    pub(crate) fn new(seed: Arc<Seed>, from: Lsn) -> SeedRecords {
        SeedRecords { seed, from, part: 0, current: None, done: false, pending: false, reached: Reached::default() }
    }

    /// Ends the reading, the target met or not.
    fn end(&mut self, met: bool) {
        self.done = true;
        self.reached.met = met;
        // A poisoned lock stays so, and `Seed::reached` reports it
        // (RULES.md R-ERR-4). So nothing is lost by not recording here.
        if let Ok(mut reached) = lock(&self.seed.reached) {
            *reached = self.reached;
        }
    }

    /// The next record of the parts in order, after the last served, on
    /// the path. It is none at their end. `part` is then the part it is of.
    fn next_record(&mut self) -> Result<Option<(Lsn, Vec<u8>)>> {
        loop {
            let Some(part) = self.seed.parts.get(self.part).cloned() else { return Ok(None) };
            if self.current.is_none() {
                self.current = Some(ObjectIn::open(&part.target, &part.object, &self.seed.reading)?);
            }
            let block = self.current.as_mut().map_or(Ok(None), ObjectIn::next)?;
            let Some(payload) = block else {
                self.current = None;
                self.part = self.part.saturating_add(1);
                continue;
            };
            let (at, bytes) = record(&payload, &part.object)?;
            if part.upto.is_some_and(|upto| at > upto) {
                self.current = None;
                self.part = self.part.saturating_add(1);
                continue;
            }
            if crate::backup::decide::serves(self.reached.records, at, self.reached.last) {
                return Ok(Some((at, bytes)));
            }
        }
    }
}

impl SeedRecords {
    /// Steps the reading over record `bytes` at `at`, ending it once the
    /// target is met or cannot be. Whether the record is served.
    fn stepped(&mut self, at: Lsn, bytes: &[u8]) -> bool {
        // A record of the first part, the backup's own, is one its files
        // need, so the target is not met before it (RULES.md D1591).
        let based = self.part == 0;
        if self.pending {
            self.end(!based);
            return false;
        }
        let last = match step(&self.seed.stop, at, bytes) {
            Step::Stop => {
                self.end(!based);
                return false;
            }
            Step::Serve => false,
            Step::ServeLast => true,
        };
        self.reached.last = at;
        self.reached.records = self.reached.records.saturating_add(1);
        if last {
            if based {
                self.pending = true;
            } else {
                self.end(true);
            }
        }
        true
    }
}

impl Iterator for SeedRecords {
    type Item = Result<(Lsn, Vec<u8>)>;

    fn next(&mut self) -> Option<Self::Item> {
        while !self.done {
            let (at, bytes) = match self.next_record() {
                Ok(Some(found)) => found,
                Ok(None) => {
                    let ends = matches!(self.seed.stop, RecoveryTarget::End | RecoveryTarget::Time(_));
                    self.end(crate::backup::decide::met_at_end((self.pending, ends)));
                    return None;
                }
                Err(e) => {
                    self.end(false);
                    return Some(Err(e));
                }
            };
            let served = self.stepped(at, &bytes);
            if served && at >= self.from {
                return Some(Ok((at, bytes)));
            }
        }
        None
    }
}
