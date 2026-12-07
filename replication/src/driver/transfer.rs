//! \[EXTENSION\] The driver's part in a state transfer (RULES.md D57,
//! `transfer.rs`).
//!
//! It serves one export for every replica fetching. The export is taken as
//! the first request comes, and numbered so a fetcher tells its answers
//! from another export's. It is let go once no request comes for a while,
//! when the database is deposed, and before it installs a transfer. There
//! is one only, because an export holds the database's checkpoints off,
//! and a second export asked of the same thread would wait on the first,
//! itself (RULES.md R-ERR-4).
//!
//! It runs a fetch of its own, begun as the consensus asks
//! (`Output::FetchState`). The fetch is kept while the consensus asks again
//! from the same replica. Its answers are taken until the export is whole,
//! and then the database installs it (`Standby::import`).
//!
//! \[EXTENSION\] An install runs with the core's lock let go, so the
//! consensus moves on meanwhile and may ask another fetch, as a view
//! change does. That fetch would clear the staging the install reads, and
//! its own staged files would be discarded as the install lets its export
//! go. So no fetch begins while an install runs, and the last one asked
//! begins once it ends (RULES.md D3621). The export fetched is found
//! whole before the consensus is told of it or anything of the database
//! goes. One that is not is let go and fetched again after a while, and
//! an install that fails once it began has the replica started again,
//! its database opened anew from nothing, so it fetches the state again
//! (RULES.md D3622). An export whose records end before this replica's
//! journal begins is never served, as a replica installing it could take
//! nothing after it (RULES.md D3623). Each refusal is told, with its
//! reason (RULES.md D3624). A replica that refused a state as before its
//! journal begins asks the member for a checkpoint, which the database
//! takes before the next export, so the fetch is served the next time
//! though the group writes nothing (RULES.md D3805).

use std::collections::VecDeque;
use std::path::Path;
use std::sync::PoisonError;
use std::time::{Duration, Instant};

use turborel::db::{RECORDS_FILE, Standby, StateSource, check_whole, decode_records, records_through};
use turborel::error::{Code, Result, SqlError};
use turborel::files::Space;
use turborel::log::Lsn;

use super::{Core, Driver, Effect, StateRefusal, misuse};
use crate::transfer::{ROOM_WAIT_TICKS, stamp};
use crate::{Input, Record, ReplicaId};

/// \[DESIGN\] The tag of a fetcher's ask that the member it fetches from
/// take a checkpoint before its next export (RULES.md D3805).
pub(super) const CHECKPOINT_WANTED: u8 = crate::capabilities::tags::CHECKPOINT_WANTED;

/// \[EXTENSION\] An export served to the replicas fetching it.
pub(super) struct Served {
    source: Box<dyn StateSource>,
    /// The ticks since a request was asked of it.
    idle: u64,
    /// Its number, by which a fetcher tells its answers from another's.
    number: u64,
}

/// \[DESIGN\] The ticks an export served waits for the next request before
/// it is let go, so a fetcher gone frees the checkpoints (RULES.md D3928).
/// A live fetcher asks again each `transfer::ASK_AGAIN_TICKS` it hears no
/// answer, so two asks lost in a row leave twice that between requests.
/// A link found dead is made again within a view timeout
/// (`transport::SILENT_TICKS`), so one more view timeout covers a link
/// lost between them. A fetcher silent for longer is gone, 20 ticks.
pub(crate) const SOURCE_IDLE_TICKS: u64 = crate::transfer::ASK_AGAIN_TICKS.saturating_mul(2).saturating_add(crate::vr::VIEW_TIMEOUT_TICKS);

/// \[EXTENSION\] What the driver keeps of a state transfer's install
/// (RULES.md D3621, D3622).
#[derive(Debug, Default)]
pub(super) struct Installs {
    /// Whether an install runs, the core's lock let go across it.
    running: bool,
    /// The replica of the last fetch the consensus asked while it ran,
    /// begun once it ends.
    asked: Option<ReplicaId>,
    /// The replica an export fetched was refused of, fetched again once
    /// these ticks pass.
    again: Option<(ReplicaId, u64)>,
}

impl Installs {
    /// Whether a fetch is still to come of an install, running, asked or
    /// to be begun again.
    pub(super) fn awaited(&self) -> bool {
        self.running || self.asked.is_some() || self.again.is_some()
    }
}

/// \[DESIGN\] The least time between two tellings of a fetch refused room,
/// a minute, as a storage refusal is told (RULES.md D3422, D3661,
/// `diagnostics::TOLD_EVERY`). A fetch waiting for room is refused again
/// at each try, which would otherwise fill the operator's log.
const REFUSAL_RETOLD: Duration = turborel::diagnostics::TOLD_EVERY;

/// \[DESIGN\] How many times over the install holds the bytes it stages:
/// the staging, and its copy as the export is put in place (RULES.md
/// D3423, D3661).
const INSTALL_COPIES: u64 = 2;

impl Driver {
    /// \[EXTENSION\] Answers the state transfer requests pending, and
    /// carries out nothing else. It is for a host whose database waits on a
    /// sync on the thread the driver turns on, as the simulator's does. That
    /// host serves the replicas fetching its state meanwhile, as a node's
    /// other threads would. An export is of the last checkpoint, which no
    /// call in progress changes.
    ///
    /// # Errors
    ///
    /// As `turn`'s, of answering.
    pub fn serve_transfers(&self, db: &dyn Standby) -> Result<()> {
        let answers = {
            let mut core = self.core()?;
            let (mut kept, mut answers) = (VecDeque::new(), Vec::new());
            while let Some(effect) = core.pending.pop_front() {
                match effect {
                    Effect::Answer(from, frame) => answers.push((from, frame)),
                    other @ (Effect::Deliver(_) | Effect::Serve(_) | Effect::Stop | Effect::Restart | Effect::Install | Effect::Retire) => {
                        kept.push_back(other);
                    }
                }
            }
            core.pending = kept;
            answers
        };
        for (from, frame) in answers {
            self.answer(db, from, &frame)?;
        }
        Ok(())
    }

    /// \[EXTENSION\] Answers `frame`, a state transfer's request from
    /// `from`, out of the database's export, taken as the first request
    /// comes and kept while requests do (RULES.md D57).
    pub(super) fn answer(&self, db: &dyn Standby, from: ReplicaId, frame: &[u8]) -> Result<()> {
        let kept = {
            let mut core = self.core()?;
            core.watch.answering(from);
            core.source.take()
        };
        let served = match kept {
            Some(served) => Some(served),
            None => self.fresh_export(db, from)?,
        };
        // Unanswered, the request is asked again, of a fresh export.
        let Some(mut served) = served else { return Ok(()) };
        let answered = {
            let core = self.core()?;
            core.transfer.serve(&mut *served.source, (from, served.number), frame)
        };
        let mut core = self.core()?;
        served.idle = 0;
        core.source = Some(served);
        if let Some(answer) = answered? {
            core.send(from, &Record::from(answer))?;
        }
        Ok(())
    }

    /// \[DESIGN\] Its database's STORAGE.MAX_BYTES was raised or lifted
    /// (`DriverJob`). A fetch waiting for room asks again at once rather
    /// than waiting out its wait, so a member catches up as soon as an
    /// operator gives it room (RULES.md D3660). A refusal of that fetch is
    /// told at once, not a minute after the last, as the export served
    /// may have grown past the limit the operator raised it to, and the
    /// operator needs the limit that admits it now (RULES.md D4270).
    ///
    /// # Errors
    ///
    /// The driver's failure, or its transport's.
    pub fn room_given(&self) -> Result<()> {
        let mut core = self.core()?;
        let core = &mut *core;
        let Some((from, fetching)) = core.fetching.as_mut() else { return Ok(()) };
        fetching.room_given();
        core.refusal_told = None;
        let (from, request) = (*from, fetching.request());
        match request {
            Some(request) => core.send(from, &Record::from(request)),
            None => Ok(()),
        }
    }

    /// A fresh export of the database, numbered, for `from`. \[EXTENSION\]
    /// It is none if its records end before the journal begins (RULES.md
    /// D3623). Its database then holds less than the log let go, as one
    /// made anew from nothing does, and a replica installing it could take
    /// nothing after it. The refusal is told once until its positions
    /// change (RULES.md D3624).
    ///
    /// \[DESIGN\] A fetcher that refused the state served as before its
    /// journal begins asks for a checkpoint (`CHECKPOINT_WANTED`). The
    /// database then takes one first, so the fresh export holds what the
    /// database holds now, though no checkpoint was due, as in a group that
    /// writes nothing (RULES.md D3805).
    fn fresh_export(&self, db: &dyn Standby, from: ReplicaId) -> Result<Option<Served>> {
        let wanted = self.core()?.checkpoint_wanted.take();
        if wanted.is_some() {
            db.checkpoint_asked();
        }
        let mut source = db.export()?;
        let through = records_through(&mut *source)?;
        let mut core = self.core()?;
        if let Some(through) = through.filter(|through| *through < core.first) {
            let first = core.first;
            let told = core.behind.replace((through, first));
            if told != Some((through, first)) {
                core.watch.refused(from, &StateRefusal::Behind { through, first });
            }
            return Ok(None);
        }
        core.behind = None;
        core.exports = core.exports.wrapping_add(1);
        Ok(Some(Served { source, idle: 0, number: stamp().wrapping_add(core.exports) }))
    }

    /// \[EXTENSION\] Installs the state transfer fetched.
    ///
    /// The records the export carries, with which its checkpoint is
    /// recovered, are first made the log after the position the export's
    /// database holds it through (`Input::Installed`). They are made durable
    /// (`Journal::flush`) before the database takes the export, so it
    /// recovers from them whatever a crash keeps. A journal behind the files
    /// has the replica fetch again, and files behind the journal never
    /// happen. \[DESIGN\] Those before where the journal begins, which it
    /// let go, are given the database once it took the export, and the
    /// consensus is told the state from there, so no record of its log
    /// goes. An export whose records end before then is refused, told, and
    /// fetched again (RULES.md D3802). An export carrying none, a modelled database's, is taken
    /// first, and the position it then holds the log through is told after.
    ///
    /// A database serving, which took the log over meanwhile, takes none,
    /// and nor does one retired, its replica removed meanwhile. The fetch is
    /// then let go. The export served is let go first, as the database it
    /// is of is replaced, and its fetchers begin again.
    pub(super) fn install(&self, db: &dyn Standby) -> Result<()> {
        let (from, fetched) = {
            let mut core = self.core()?;
            let Some((from, fetching)) = core.fetching.take() else { return Ok(()) };
            // [DESIGN] RULES.md D3804. A primary not promoted yet, which
            // waits for the state its database lacks, takes it.
            if core.promoted || core.retired {
                return Ok(());
            }
            core.source = None;
            let fetched = fetching.fetched()?;
            core.installs.running = true;
            (from, fetched)
        };
        // The export fetched is dropped as this returns, its staging with it.
        let installed = self.install_fetched(db, from, fetched);
        let mut core = self.core.lock().unwrap_or_else(PoisonError::into_inner);
        core.installs.running = false;
        let asked = core.installs.asked.take();
        installed?;
        match asked {
            Some(asked) => core.fetch_from(asked),
            None => Ok(()),
        }
    }

    /// `install`'s work, of `fetched`, from `from`. An export not whole is
    /// let go and fetched again (RULES.md D3622). An install that fails is
    /// an I/O failure, so the replica is started again.
    fn install_fetched(&self, db: &dyn Standby, from: ReplicaId, mut fetched: Box<dyn StateSource>) -> Result<()> {
        let checked = check_whole(&mut *fetched).and_then(|()| records_of(&mut *fetched));
        let carried = match checked {
            Ok(carried) => carried,
            Err(refused) => return self.fetch_again(from, fetched, &StateRefusal::NotWhole { why: refused.msg }),
        };
        if let Some((holds, mut records)) = carried {
            // [DESIGN] RULES.md D3802. The records the journal let go, which
            // the export carries, are given the database as it takes the
            // export, and the log takes up those after. An export whose
            // records end before the journal begins would leave a gap.
            let first = self.core()?.first;
            let early = usize::try_from(first.0.saturating_sub(holds.0)).unwrap_or(usize::MAX);
            let through = Lsn(holds.0.saturating_add(u64::try_from(records.len()).unwrap_or(u64::MAX)));
            if early > records.len() {
                return self.fetch_again(from, fetched, &StateRefusal::Before { through, first });
            }
            let taken: Vec<Record> = records.drain(..early).collect();
            let after = Lsn(holds.0.max(first.0));
            {
                let mut core = self.core()?;
                core.step(Input::Installed { holds: after, records })?;
                let durable = core.journal.flush()?;
                for at in durable {
                    core.step(Input::Persisted(at))?;
                }
            }
            let held = db.import(fetched).map_err(|e| failed_install(&e))?;
            if held != holds {
                return Err(misuse(&format!(
                    "a state transfer installed holds the log through {}, its export through {}",
                    held.0, holds.0
                )));
            }
            if !taken.is_empty() {
                let mut replayed = taken.into_iter().zip(holds.0.saturating_add(1)..).map(|(record, at)| Ok((Lsn(at), record.to_vec())));
                db.replay(&mut replayed).map_err(|e| failed_install(&e))?;
            }
            let mut core = self.core()?;
            core.holds = after;
            core.watch.installed(after);
            core.check_rejoined();
            core.serve_owed();
            return Ok(());
        }
        let holds = db.import(fetched).map_err(|e| failed_install(&e))?;
        let mut core = self.core()?;
        core.holds = holds;
        core.watch.installed(holds);
        core.step(Input::Installed { holds, records: Vec::new() })?;
        core.serve_owed();
        Ok(())
    }

    /// `fetched`, from `from`, let go with its staging, and fetched again
    /// once `ROOM_WAIT_TICKS` pass, as many as let the replica serving
    /// drop the export it keeps and take a fresh one (RULES.md D3622,
    /// D3802). The refusal is told, `refused` (RULES.md D3624). One as
    /// before the journal begins asks that replica for a checkpoint first
    /// (RULES.md D3805).
    fn fetch_again(&self, from: ReplicaId, fetched: Box<dyn StateSource>, refused: &StateRefusal) -> Result<()> {
        drop(fetched);
        let mut core = self.core()?;
        core.watch.refused(from, refused);
        if matches!(refused, StateRefusal::Before { .. }) {
            core.send(from, &Record::from(vec![CHECKPOINT_WANTED]))?;
        }
        core.installs.again = Some((from, ROOM_WAIT_TICKS));
        Ok(())
    }
}

/// \[EXTENSION\] An install's failure `e`, as an I/O failure, so the
/// driver's job starts the replica again (RULES.md D1429, D3622). Its
/// database, opened again in place, is made anew from nothing if the
/// install had begun replacing its state, and its replica fetches the
/// state again.
fn failed_install(e: &SqlError) -> SqlError {
    SqlError::new(
        Code::Io,
        format!(
            "[EXTENSION] RULES.md D3622: a state transfer's install failed, so the replica starts again to fetch it again: {}",
            e.described()
        ),
    )
}

/// \[DESIGN\] The least STORAGE.MAX_BYTES that admits a fetch of an
/// export of `bytes` into a database whose room, its staging left out, is
/// `kept`. That is the files it keeps with their reserve, and the export
/// twice, staged and copied into place, as a staged write is admitted
/// while those stay within the limit (RULES.md D3423, D3661, D4271). With
/// no room known, the export twice.
fn needs(kept: Option<Space>, bytes: u64) -> u64 {
    let files = kept.map_or(0, |kept| kept.used.saturating_add(kept.reserve));
    files.saturating_add(bytes.saturating_mul(INSTALL_COPIES))
}

/// \[DESIGN\] The bytes of an export's records read at a time, a piece
/// of a transfer's (`transfer::PIECE`, RULES.md D3928). The records came
/// in pieces of that size, and are read whole into memory, so a buffer of
/// one piece adds a share of them only, and a read is made for each piece
/// that came.
const RECORDS_READ: usize = crate::transfer::PIECE;

/// The records `source` carries (`RECORDS_FILE`), if it carries any. They
/// are the position the export's database holds the log through, and the
/// records after it.
fn records_of(source: &mut dyn StateSource) -> Result<Option<(Lsn, Vec<Record>)>> {
    let Some(index) = source.files().iter().position(|f| f.within == Path::new(RECORDS_FILE)) else { return Ok(None) };
    let length = source.files().get(index).map_or(0, |f| f.length);
    let mut bytes = Vec::new();
    let mut piece = vec![0; RECORDS_READ];
    while u64::try_from(bytes.len()).unwrap_or(u64::MAX) < length {
        let read = source.read(index, u64::try_from(bytes.len()).unwrap_or(u64::MAX), &mut piece)?;
        if read == 0 {
            return Err(misuse("an export's records end before their length"));
        }
        bytes.extend_from_slice(piece.get(..read).unwrap_or_default());
    }
    let (holds, records) = decode_records(&bytes)?;
    drop(bytes);
    Ok(Some((holds, records.into_iter().map(Record::from).collect())))
}

impl Core {
    /// \[DESIGN\] Fetcher `from` asked for a checkpoint, its state refused
    /// as before its journal begins. The export kept is let go, so the next
    /// request is served a fresh one, which the database takes a checkpoint
    /// for first (RULES.md D3805).
    pub(super) fn checkpoint_wanted(&mut self, from: ReplicaId) {
        self.checkpoint_wanted = Some(from);
        self.source = None;
    }

    /// \[EXTENSION\] An answer frame from `from` for the state transfer being
    /// fetched, if one is from it. Once the fetch is done, the transfer is
    /// installed.
    pub(super) fn took_answer(&mut self, from: ReplicaId, frame: &[u8]) -> Result<()> {
        let Some((serving, fetching)) = self.fetching.as_mut() else { return Ok(()) };
        if *serving != from {
            return Ok(());
        }
        let done = fetching.take(frame)?;
        let refused = fetching.refused();
        let request = if done {
            self.pending.push_back(Effect::Install);
            None
        } else {
            fetching.request()
        };
        if let Some(bytes) = refused {
            self.tell_refused(from, bytes);
        }
        match request {
            Some(request) => self.send(from, &Record::from(request)),
            None => Ok(()),
        }
    }

    /// \[EXTENSION\] `FetchState`, a fetch begun from `from`. One from it
    /// already under way goes on, as the consensus asking again does not
    /// disturb it. One from another replica is let go, with its install if
    /// one is pending.
    pub(super) fn fetch_from(&mut self, from: ReplicaId) -> Result<()> {
        // [EXTENSION] RULES.md D3621. None begins while an install runs.
        if self.installs.running {
            self.installs.asked = Some(from);
            return Ok(());
        }
        self.installs.again = None;
        if self.fetching.as_ref().is_some_and(|(source, _)| *source == from) {
            return Ok(());
        }
        self.pending.retain(|effect| !matches!(effect, Effect::Install));
        self.refusal_told = None;
        self.watch.fetching(from);
        let mut fetching = self.transfer.begin(from)?;
        if let Some(request) = fetching.request() {
            self.send(from, &Record::from(request))?;
        }
        self.fetching = Some((from, fetching));
        Ok(())
    }

    /// \[DESIGN\] Tells that the fetch from `from`, of an export of
    /// `bytes`, was refused room by STORAGE.MAX_BYTES, with the least limit
    /// that admits it. That counts the files its database keeps, as looked
    /// at as this turn of the driver began and without the staging the
    /// fetch let go, with the reserve, and the export twice, staged and
    /// copied into place (RULES.md D3661, D4271). It is told as a fetch is first refused, and at
    /// most once a minute after, but at once after its limit was raised
    /// (RULES.md D4270).
    fn tell_refused(&mut self, from: ReplicaId, bytes: u64) {
        let now = Instant::now();
        if self.refusal_told.is_some_and(|told| now.saturating_duration_since(told) < REFUSAL_RETOLD) {
            return;
        }
        self.refusal_told = Some(now);
        self.watch.transfer_refused(from, bytes, needs(self.rooms.kept(), bytes));
    }

    /// \[EXTENSION\] A tick of a state transfer. A request waited on is asked
    /// again. The export served is let go if no request asked of it for a
    /// while, so checkpoints go on. A fetch whose export was refused begins
    /// again once its wait is over (RULES.md D3622).
    pub(super) fn tick_transfer(&mut self) -> Result<()> {
        if let Some((from, ticks)) = self.installs.again {
            self.installs.again = ticks.checked_sub(1).map(|left| (from, left));
            if ticks == 0 {
                self.fetch_from(from)?;
            }
        }
        let asked = self.fetching.as_mut().and_then(|(from, fetching)| {
            fetching.waited();
            fetching.request().map(|request| (*from, request))
        });
        if let Some((from, request)) = asked {
            self.send(from, &Record::from(request))?;
        }
        if let Some(served) = self.source.as_mut() {
            served.idle = served.idle.saturating_add(1);
            if served.idle >= SOURCE_IDLE_TICKS {
                self.source = None;
            }
        }
        Ok(())
    }
}

// Unit tests of the limit a refused fetch tells (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
