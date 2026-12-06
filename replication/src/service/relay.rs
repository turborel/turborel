//! \[EXTENSION\] A member of the log service, holding a group's log and no
//! database (RULES.md D3100, D3101). The driver joins it as it joins a
//! replica's database, through the core's `Standby` seam. It is given the
//! committed records, and keeps of them only what the service needs: the
//! claim in force and the floor. As primary it is given the group's log,
//! and appends the records its clients send.
//!
//! Each record of the group's log is wrapped by a tag byte, so a client's
//! records and the service's own are told apart. A client's record is
//! DATA. A claim, by which a writer fences every earlier one, is CLAIM,
//! holding the writer's nonce, the address clients find it at, and the
//! address it takes range links at, empty if none (RULES.md D3788). Its
//! epoch is the position the
//! claim took, which no other committed record takes, so two writers never
//! hold one epoch. FLOOR names the position below which a page node holds
//! the records in a checkpoint, so they may go.
//!
//! ```text
//! DATA   0 | record
//! CLAIM  1 | nonce u64 | address | range-link address
//! FLOOR  2 | through u64
//! ```
//!
//! What it keeps is written to the file `relay` in its directory as the
//! claim or the floor changes, before the log before the floor is let go,
//! so a member started again knows both though the records are gone. The
//! file is written whole beside and renamed over, with a digest.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use turborel::bytes::{Put, Reader};
use turborel::db::{ExportedFile, Standby, StateSource};
use turborel::disk::io::{Durability, FileSystem, OpenMode};
use turborel::error::{Code, Result, SqlError};
use turborel::hash::xxhash::xxh3_64;
use turborel::log::Log;

use crate::Lsn;

/// \[EXTENSION\] A record of a client's.
pub const DATA: u8 = 0;
/// \[EXTENSION\] A writer's claim.
pub const CLAIM: u8 = 1;
/// \[EXTENSION\] A page node's floor.
pub const FLOOR: u8 = 2;

/// \[EXTENSION\] The name of the file of what a member keeps.
pub const RELAY_FILE: &str = "relay";
/// The file written beside before it is renamed over.
const RELAY_NEXT: &str = "relay.next";
/// \[EXTENSION\] What the file begins with, its name and version.
const MAGIC: &[u8; 8] = b"TBRELAY\x01";
/// What a record is called in errors.
const WHAT: &str = "a record of the log service";

/// \[EXTENSION\] A client's record wrapped.
pub fn data(record: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(record.len().saturating_add(1));
    out.push(DATA);
    out.extend_from_slice(record);
    out
}

/// \[EXTENSION\] A claim's record, of the writer `nonce` taking clients at
/// `address` and range links at `link` (RULES.md D3788).
pub fn claim(nonce: u64, (address, link): (&str, &str)) -> Vec<u8> {
    let mut out = vec![CLAIM];
    out.put_u64(nonce);
    out.put_str(address);
    out.put_str(link);
    out
}

/// \[EXTENSION\] A floor's record.
pub fn floor(through: Lsn) -> Vec<u8> {
    let mut out = vec![FLOOR];
    out.put_u64(through.0);
    out
}

/// \[EXTENSION\] A record of the group's log, unwrapped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wrapped<'a> {
    /// A client's record.
    Data(&'a [u8]),
    /// A claim, its writer's nonce, address and link address.
    Claim(u64, String, String),
    /// A floor.
    Floor(Lsn),
}

/// \[EXTENSION\] The record `bytes` wraps.
///
/// # Errors
///
/// SQLCODE -916 if it is malformed, or of no tag.
pub fn unwrap(bytes: &[u8]) -> Result<Wrapped<'_>> {
    let Some((&tag, rest)) = bytes.split_first() else { return Err(malformed("an empty record")) };
    let mut r = Reader::new(rest, WHAT);
    let wrapped = match tag {
        DATA => return Ok(Wrapped::Data(rest)),
        CLAIM => Wrapped::Claim(r.u64()?, r.str()?, r.str()?),
        FLOOR => Wrapped::Floor(Lsn(r.u64()?)),
        other => return Err(malformed(&format!("a record of tag {other}"))),
    };
    r.finish()?;
    Ok(wrapped)
}

/// A malformed record or file (SQLCODE -916).
fn malformed(why: &str) -> SqlError {
    SqlError::new(Code::Corrupt, format!("[EXTENSION] RULES.md D3101: {why}"))
}

/// \[EXTENSION\] What a member keeps of its group's log.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RelayState {
    /// The claim in force, by its record's position, 0 if none.
    pub epoch: u64,
    /// Its writer's nonce.
    pub nonce: u64,
    /// Where its writer takes clients.
    pub leader: String,
    /// Where its writer takes range links (RULES.md D3788).
    pub link: String,
    /// The floor, below which records may go.
    pub floor: Lsn,
    /// Through where it was given the records.
    pub through: Lsn,
}

impl RelayState {
    /// Its bytes, as the file and an export hold them.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        out.put_u64(self.epoch);
        out.put_u64(self.nonce);
        out.put_str(&self.leader);
        out.put_str(&self.link);
        out.put_u64(self.floor.0);
        out.put_u64(self.through.0);
        let digest = xxh3_64(&out);
        out.put_u64(digest);
        out
    }

    /// The state `bytes` hold.
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if they are not one, or fail their digest.
    pub fn decode(bytes: &[u8]) -> Result<RelayState> {
        let Some((body, digest)) = bytes.split_last_chunk::<8>() else { return Err(malformed("a relay's state cut short")) };
        if xxh3_64(body) != u64::from_le_bytes(*digest) {
            return Err(malformed("a relay's state fails its digest"));
        }
        let rest = body.strip_prefix(MAGIC.as_slice()).ok_or_else(|| malformed("no relay's state"))?;
        let mut r = Reader::new(rest, "a relay's state");
        let (epoch, nonce, leader, link) = (r.u64()?, r.u64()?, r.str()?, r.str()?);
        let state = RelayState { epoch, nonce, leader, link, floor: Lsn(r.u64()?), through: Lsn(r.u64()?) };
        r.finish()?;
        Ok(state)
    }

    /// It with `record`, at `at`, taken. It gives whether the claim or the
    /// floor changed.
    fn take(&mut self, at: Lsn, record: &[u8]) -> Result<bool> {
        self.through = at;
        Ok(match unwrap(record)? {
            Wrapped::Data(_) => false,
            Wrapped::Claim(nonce, address, link) => {
                (self.epoch, self.nonce, self.leader, self.link) = (at.0, nonce, address, link);
                true
            }
            Wrapped::Floor(through) => {
                let rose = through > self.floor;
                self.floor = self.floor.max(through);
                rose
            }
        })
    }
}

/// What a relay holds under its lock.
#[derive(Default)]
struct Kept {
    state: RelayState,
    /// The group's log, while it serves as primary.
    log: Option<Arc<dyn Log>>,
    /// The claim in force in the log as it is held here, given or not: the
    /// position of the last claim record, its writer's nonce, address and
    /// link address.
    current: (u64, u64, String, String),
}

/// \[EXTENSION\] A member's standby, as the module's documentation tells.
pub struct Relay {
    fs: Arc<dyn FileSystem>,
    dir: PathBuf,
    kept: Mutex<Kept>,
}

impl Relay {
    /// The relay of the member kept in `dir` of `fs`, from its file if it
    /// has one.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if the file cannot be read, -916 if it is damaged.
    pub fn open(fs: Arc<dyn FileSystem>, dir: &Path) -> Result<Relay> {
        let path = dir.join(RELAY_FILE);
        let state = if fs.exists(&path)? { RelayState::decode(&read_whole(&*fs, &path)?)? } else { RelayState::default() };
        let current = (state.epoch, state.nonce, state.leader.clone(), state.link.clone());
        let kept = Kept { state, current, ..Kept::default() };
        Ok(Relay { fs, dir: dir.to_path_buf(), kept: Mutex::new(kept) })
    }

    /// What it keeps, locked. Each change leaves it whole.
    fn kept(&self) -> MutexGuard<'_, Kept> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// \[EXTENSION\] Notes that its group's log begins after `base`, as
    /// a group made new at a base begins (RULES.md D3601): it holds the log
    /// through it, written before it is kept.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if the file cannot be written.
    pub fn begin_at(&self, base: Lsn) -> Result<()> {
        let mut kept = self.kept();
        let state = RelayState { through: base, ..kept.state.clone() };
        self.persist(&state)?;
        kept.state = state;
        Ok(())
    }

    /// \[EXTENSION\] What it was given of the log.
    pub fn state(&self) -> RelayState {
        self.kept().state.clone()
    }

    /// \[EXTENSION\] The group's log, while it serves as primary.
    pub fn log(&self) -> Option<Arc<dyn Log>> {
        self.kept().log.clone()
    }

    /// \[EXTENSION\] The claim in force in the log held here, by the position
    /// of its record, with its writer's address and link address.
    pub fn current(&self) -> (u64, String, String) {
        let kept = self.kept();
        (kept.current.0, kept.current.2.clone(), kept.current.3.clone())
    }

    /// \[EXTENSION\] The nonce of the writer of the claim in force in the
    /// log held here.
    pub fn current_nonce(&self) -> u64 {
        self.kept().current.1
    }

    /// \[EXTENSION\] Appends `records`, a client's, to the log, if this
    /// member serves as primary, the claim in force is the writer
    /// `nonce`'s of `epoch`, and that claim is committed, the log being
    /// committed through `committed` (RULES.md D3101).
    /// Claims and appends take turns, so none slips between the check and
    /// the append.
    ///
    /// # Errors
    ///
    /// SQLCODE -919 if it serves as no primary; the log's.
    pub fn append(&self, (epoch, nonce, committed): (u64, u64, Lsn), records: &[Vec<u8>]) -> Result<Taken> {
        let kept = self.kept();
        let log = kept.log.clone().ok_or_else(not_serving)?;
        if kept.current.0 != epoch || kept.current.1 != nonce {
            return Ok(Taken::Fenced(kept.current.0));
        }
        // A claim not committed may be replaced by a later view, and its
        // position given to another writer's claim.
        if committed < Lsn(epoch) {
            return Ok(Taken::Unsettled(epoch));
        }
        let wrapped: Vec<Vec<u8>> = records.iter().map(|r| data(r)).collect();
        let appended = log.append_all(&wrapped);
        drop(kept);
        appended.map(Taken::At)
    }

    /// \[EXTENSION\] Appends a claim of the writer `nonce` at `address`,
    /// taking range links at `link`, and gives its record's position, its
    /// epoch.
    ///
    /// # Errors
    ///
    /// SQLCODE -919 if it serves as no primary; the log's.
    pub fn claim(&self, nonce: u64, (address, link): (&str, &str)) -> Result<Lsn> {
        let mut kept = self.kept();
        let log = kept.log.clone().ok_or_else(not_serving)?;
        let at = log.append(&claim(nonce, (address, link)))?;
        kept.current = (at.0, nonce, address.to_owned(), link.to_owned());
        Ok(at)
    }

    /// \[EXTENSION\] Takes the records its log committed through
    /// `committed` past those it was given, as a primary is given none, so
    /// it knows the claims and floors committed and lets go the log below
    /// a floor risen (RULES.md D3101).
    ///
    /// # Errors
    ///
    /// As the log's reads, or the state's write.
    pub fn catch_up(&self, committed: Lsn) -> Result<()> {
        let Some(log) = self.log() else { return Ok(()) };
        let from = Lsn(self.state().through.0.saturating_add(1));
        if from > committed {
            return Ok(());
        }
        let mut records = log.read_from(from).take_while(|read| read.as_ref().map_or(true, |(at, _)| *at <= committed));
        self.replay(&mut records).map(drop)
    }

    /// \[EXTENSION\] Appends a floor at `through`, and gives its position.
    ///
    /// # Errors
    ///
    /// SQLCODE -919 if it serves as no primary; the log's.
    pub fn set_floor(&self, through: Lsn) -> Result<Lsn> {
        let kept = self.kept();
        let log = kept.log.clone().ok_or_else(not_serving)?;
        let at = log.append(&floor(through));
        drop(kept);
        at
    }

    /// Writes `state` to its file, whole beside and renamed over.
    fn persist(&self, state: &RelayState) -> Result<()> {
        let (next, path) = (self.dir.join(RELAY_NEXT), self.dir.join(RELAY_FILE));
        self.fs.create_dir_all(&self.dir)?;
        if self.fs.exists(&next)? {
            self.fs.remove(&next)?;
        }
        let file = self.fs.open(&next, OpenMode::CreateNew)?;
        file.write_all_at(&state.encode(), 0)?;
        file.sync(Durability::Full)?;
        drop(file);
        self.fs.rename(&next, &path)?;
        self.fs.sync_dir(&self.dir)
    }

    /// Scans the records of `log` past those given, held and not yet
    /// committed, for the last claim, as a primary that has not been given
    /// them must still know it (RULES.md D3101).
    fn scan(log: &dyn Log, from: Lsn) -> Result<Option<(u64, u64, String, String)>> {
        let mut last = None;
        for read in log.read_from(from) {
            let (at, record) = read?;
            if let Wrapped::Claim(nonce, address, link) = unwrap(&record)? {
                last = Some((at.0, nonce, address, link));
            }
        }
        Ok(last)
    }
}

/// The bytes of the file at `path`, whole.
fn read_whole(fs: &dyn FileSystem, path: &Path) -> Result<Vec<u8>> {
    let file = fs.open(path, OpenMode::ReadOnly)?;
    let size = usize::try_from(file.size()?).unwrap_or(usize::MAX);
    let mut bytes = vec![0; size];
    let read = file.read_at(&mut bytes, 0)?;
    bytes.truncate(read);
    Ok(bytes)
}

/// \[EXTENSION\] The refusal of a member that serves as no primary, as a
/// connection lost, so its client asks another (SQLSTATE 08006).
pub fn not_serving() -> SqlError {
    SqlError::new(Code::Connection, "[EXTENSION] RULES.md D3101: this member serves as no primary of the group, so ask another")
        .with_state(turborel::error::SqlState::CONNECTION_FAILURE)
}

/// \[EXTENSION\] What became of a client's records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Taken {
    /// Appended, at these positions.
    At(Vec<Lsn>),
    /// Refused, as a later writer claimed the log, at this epoch.
    Fenced(u64),
    /// Refused, as the writer's claim of this epoch is not committed yet.
    Unsettled(u64),
}

/// An export of a relay, its state as the image, with no files.
struct Exported {
    image: Vec<u8>,
}

impl StateSource for Exported {
    fn image(&self) -> &[u8] {
        &self.image
    }
    fn files(&self) -> &[ExportedFile] {
        &[]
    }
    fn read(&mut self, _file: usize, _at: u64, _into: &mut [u8]) -> Result<usize> {
        Err(SqlError::new(Code::Api, "[EXTENSION] RULES.md D3101: a relay's export has no files"))
    }
}

impl Standby for Relay {
    /// Takes each record, keeping the claim and the floor. As either
    /// changes, the state is written first, and then the log before a
    /// floor risen is let go.
    fn replay(&self, records: &mut dyn Iterator<Item = Result<(Lsn, Vec<u8>)>>) -> Result<Lsn> {
        let mut kept = self.kept();
        let mut state = kept.state.clone();
        let (mut changed, mut last) = (false, Lsn(0));
        for read in records {
            let (at, record) = read?;
            changed |= state.take(at, &record)?;
            last = at;
        }
        if changed {
            self.persist(&state)?;
        }
        let (floor, rose) = (state.floor, state.floor > kept.state.floor);
        if kept.log.is_none() || state.epoch > kept.current.0 {
            kept.current = (state.epoch, state.nonce, state.leader.clone(), state.link.clone());
        }
        kept.state = state;
        let log = kept.log.clone();
        drop(kept);
        if let (true, Some(log)) = (rose, log) {
            log.truncate_before(floor)?;
        }
        Ok(last)
    }

    /// Keeps `log`, knowing the last claim in it, given or not. A claim it
    /// held as primary before, and never given, may be one a later view
    /// replaced, so the claim in force is the last given unless the log
    /// past it holds a later one.
    fn promote(&self, log: Arc<dyn Log>) -> Result<()> {
        let mut kept = self.kept();
        let from = Lsn(kept.state.through.0.saturating_add(1));
        let given = (kept.state.epoch, kept.state.nonce, kept.state.leader.clone(), kept.state.link.clone());
        kept.current = Relay::scan(&*log, from)?.unwrap_or(given);
        kept.log = Some(log);
        Ok(())
    }

    fn depose(&self) -> Result<()> {
        self.kept().log = None;
        Ok(())
    }

    fn reopen(&self) -> Result<Lsn> {
        let mut kept = self.kept();
        kept.log = None;
        kept.current = (kept.state.epoch, kept.state.nonce, kept.state.leader.clone(), kept.state.link.clone());
        Ok(kept.state.through)
    }

    fn export(&self) -> Result<Box<dyn StateSource>> {
        Ok(Box::new(Exported { image: self.kept().state.encode() }))
    }

    /// Takes the state the export holds, written before it is kept.
    fn import(&self, source: Box<dyn StateSource>) -> Result<Lsn> {
        let state = RelayState::decode(source.image())?;
        self.persist(&state)?;
        let mut kept = self.kept();
        kept.current = (state.epoch, state.nonce, state.leader.clone(), state.link.clone());
        let through = state.through;
        kept.state = state;
        Ok(through)
    }

    /// Serves nothing more, its log let go.
    fn retire(&self) -> Result<()> {
        self.kept().log = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
