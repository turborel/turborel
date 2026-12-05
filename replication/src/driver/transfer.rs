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
//! whole, and of a state its records reach, before the consensus is told
//! of it or anything of the database goes. One that is not is let go and
//! fetched again after a while, and an install that fails once it began
//! has the replica started again, its database opened anew from nothing,
//! so it fetches the state again (RULES.md D3622). An export whose records
//! end before this replica's journal begins is never served, as a
//! replica installing it could take nothing after it, and one of a
//! database holding nothing is never installed over a journal that let
//! records go (RULES.md D3623).

use std::collections::VecDeque;

use std::path::Path;
use std::sync::PoisonError;

use turborel::db::{RECORDS_FILE, Standby, StateSource, check_whole, decode_records, records_through};
use turborel::error::{Code, Result, SqlError};
use turborel::log::Lsn;

use super::{Core, Driver, Effect, misuse};
use crate::transfer::{ROOM_WAIT_TICKS, stamp};
use crate::{Input, Record, ReplicaId};

/// \[EXTENSION\] An export served to the replicas fetching it.
pub(super) struct Served {
    source: Box<dyn StateSource>,
    /// The ticks since a request was asked of it.
    idle: u64,
    /// Its number, by which a fetcher tells its answers from another's.
    number: u64,
}

/// \[DESIGN\] The ticks an export served waits for the next request before
/// it is let go, so a fetcher gone frees the checkpoints. It is a few
/// heartbeats.
pub(crate) const SOURCE_IDLE_TICKS: u64 = 20;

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
            None => self.fresh_export(db)?,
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

    /// A fresh export of the database, numbered. \[EXTENSION\] It is none
    /// if its records end before the journal begins (RULES.md D3623). Its
    /// database then holds less than the log let go, as one made anew from
    /// nothing does, and a replica installing it could take nothing after it.
    fn fresh_export(&self, db: &dyn Standby) -> Result<Option<Served>> {
        let mut source = db.export()?;
        let through = records_through(&mut *source)?;
        let mut core = self.core()?;
        if through.is_some_and(|through| through < core.first) {
            return Ok(None);
        }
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
    /// happen. An export carrying none, a modelled database's, is taken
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
            if core.serving.is_some() || core.retired {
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

    /// `install`'s work, of `fetched`, from `from`. An export not whole, or
    /// of a database holding nothing over a journal that let records go,
    /// is let go and fetched again (RULES.md D3622, D3623). An install that
    /// fails is an I/O failure, so the replica is started again.
    fn install_fetched(&self, db: &dyn Standby, from: ReplicaId, mut fetched: Box<dyn StateSource>) -> Result<()> {
        let checked = check_whole(&mut *fetched).and_then(|()| records_of(&mut *fetched));
        // Refused, the export is fetched again, its failure told by none,
        // as the replica fetching goes on as it waits.
        let Ok(carried) = checked else { return self.fetch_again(from, fetched) };
        if empty_over(carried.as_ref(), self.core()?.first) {
            return self.fetch_again(from, fetched);
        }
        if let Some((holds, records)) = carried {
            {
                let mut core = self.core()?;
                core.step(Input::Installed { holds, records })?;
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
            let mut core = self.core()?;
            core.holds = holds;
            core.watch.installed(holds);
            return Ok(());
        }
        let holds = db.import(fetched).map_err(|e| failed_install(&e))?;
        let mut core = self.core()?;
        core.holds = holds;
        core.watch.installed(holds);
        core.step(Input::Installed { holds, records: Vec::new() })
    }

    /// `fetched`, from `from`, let go with its staging, and fetched again
    /// once `ROOM_WAIT_TICKS` pass, as many as let the replica serving
    /// drop the export it keeps and take a fresh one (RULES.md D3622).
    fn fetch_again(&self, from: ReplicaId, fetched: Box<dyn StateSource>) -> Result<()> {
        drop(fetched);
        self.core()?.installs.again = Some((from, ROOM_WAIT_TICKS));
        Ok(())
    }
}

/// \[EXTENSION\] Whether `carried`, an export's records, are of a
/// database holding nothing, while the journal, beginning after `first`,
/// let records go (RULES.md D3623). A database holds them only as its
/// files, so such an export lost them, as one made anew from nothing has.
fn empty_over(carried: Option<&(Lsn, Vec<Record>)>, first: Lsn) -> bool {
    carried.is_some_and(|(holds, records)| *holds == Lsn(0) && records.is_empty() && first > Lsn(0))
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

/// \[DESIGN\] The bytes of an export's records read at a time, 64 KiB.
/// That is enough that a read's cost is shared by many records, and few
/// enough that the buffer is small beside the records it reads.
const RECORDS_READ: usize = 64 * 1024;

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
    /// \[EXTENSION\] An answer frame from `from` for the state transfer being
    /// fetched, if one is from it. Once the fetch is done, the transfer is
    /// installed.
    pub(super) fn took_answer(&mut self, from: ReplicaId, frame: &[u8]) -> Result<()> {
        let Some((serving, fetching)) = self.fetching.as_mut() else { return Ok(()) };
        if *serving != from {
            return Ok(());
        }
        let request = if fetching.take(frame)? {
            self.pending.push_back(Effect::Install);
            None
        } else {
            fetching.request()
        };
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
        self.watch.fetching(from);
        let mut fetching = self.transfer.begin(from)?;
        if let Some(request) = fetching.request() {
            self.send(from, &Record::from(request))?;
        }
        self.fetching = Some((from, fetching));
        Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [EXTENSION] RULES.md D3623. An export of a database
    /// holding nothing, through 0 with no record after, is refused over a
    /// journal that let records go. MC/DC of its three conditions, each
    /// shown against the refusal: an export holding through a position, one
    /// carrying records, and a journal that let none go each install. An
    /// export that carries no records, a modelled database's, is never
    /// refused here.
    #[test]
    fn an_empty_export_is_refused_over_a_journal_that_let_records_go() {
        let record: Record = Record::from(&b"r"[..]);
        assert!(empty_over(Some(&(Lsn(0), Vec::new())), Lsn(5)), "nothing, over records let go");
        assert!(!empty_over(Some(&(Lsn(3), Vec::new())), Lsn(5)), "holding through a position");
        assert!(!empty_over(Some(&(Lsn(0), vec![record])), Lsn(5)), "carrying records");
        assert!(!empty_over(Some(&(Lsn(0), Vec::new())), Lsn(0)), "no record let go");
        assert!(!empty_over(None, Lsn(5)), "no records carried");
    }
}
