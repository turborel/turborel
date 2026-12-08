//! \[EXTENSION\] A replica's journal, an extension point (RULES.md D57,
//! R-SAFE-3). It is where a driver keeps what its consensus has it persist,
//! the records of its log and the protocol's own state, so a replica made
//! again after a crash has not forgotten what it did. "If nodes record
//! their state on disk before sending messages, a node will be able to
//! rejoin the system as soon as it has reinitialized its state by reading
//! from disk" [VRR §4.3].
//!
//! The built-in one is [`LogJournal`], a journal kept in a core `Log`, so a journal
//! on files is the core's file log, checksummed, encoded through the
//! database's encodings, and cut at a torn end as the database's own log
//! is (RULES.md D25).

use std::collections::BTreeMap;
use std::sync::Arc;

use turborel::bytes::{Put, Reader};
use turborel::error::Result;
use turborel::log::Log;

use crate::{Configuration, Lsn, Mark, Member, Recovered, ReplicaId};

/// \[EXTENSION\] A replica's journal, where the outputs `Persist`,
/// `Truncate` and `PersistState` of a [`Consensus`](crate::Consensus) are
/// carried out.
///
/// Its contract follows.
/// * Writes take effect in the order given. A crash keeps a prefix of
///   them, and every write before a `sync` or `persist_state` that returned.
/// * `persist_state` makes the state, and every write before it, durable
///   at once, before it returns.
/// * `sync` returns the positions of the records made durable since it
///   last returned, each once, in the order they were persisted. Those
///   `persist_state` and `flush` made durable are among them. A journal on
///   a slow disk may make its writes durable after `sync` returns.
/// * `flush` makes every write durable, before it returns, and returns
///   as `sync` does.
/// * \[DESIGN\] A sync may be begun under the driver's lock and waited for
///   apart from it (`begin_sync`, `end_sync`, RULES.md D1635). One is in
///   flight at a time. `end_sync` then returns as `sync` does.
/// * Opened again, it holds what a crash kept (`Recovered`), the records
///   as the writes left them, and the last state.
pub trait Journal: Send {
    /// Whether what it makes durable survives a crash.
    fn durable(&self) -> bool;
    /// Writes `record` at `at`, the position after its last.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if it cannot be written.
    fn persist(&mut self, at: Lsn, record: &[u8]) -> Result<()>;
    /// Removes the records after `after`.
    ///
    /// # Errors
    ///
    /// As `persist`.
    fn truncate(&mut self, after: Lsn) -> Result<()>;
    /// \[EXTENSION\] Lets the records through `through` go (RULES.md D57,
    /// log retention). Opened again, the journal's records begin after it
    /// (`Recovered::first`), whether or not it held every one through it.
    /// \[DESIGN\] One at or before where they begin lets nothing go, and
    /// opened again tells nothing (RULES.md D3800).
    /// Whatever it lets go, opened again it holds the last state,
    /// and the mark of each record it holds (RULES.md D3500).
    ///
    /// # Errors
    ///
    /// As `persist`.
    fn retain(&mut self, through: Lsn) -> Result<()>;
    /// \[EXTENSION\] Marks the record at `at`, persisted before or next,
    /// as the reconfiguration `mark` [VRR §7]. Opened again, the journal's
    /// `Recovered::marks` has it, as long as the record is held. A mark at
    /// the position after the last is the record's persisted next, at once,
    /// and void otherwise, as a record persisted there later, after a crash
    /// lost the one marked, is another's.
    ///
    /// # Errors
    ///
    /// As `persist`.
    fn mark(&mut self, at: Lsn, mark: &Mark) -> Result<()>;
    /// Writes the protocol's state, and makes it and every write before it
    /// durable.
    ///
    /// # Errors
    ///
    /// As `persist`, or if it cannot be made durable.
    fn persist_state(&mut self, state: &[u8]) -> Result<()>;
    /// The records made durable since it last returned, by position, the
    /// writes given made durable as the journal has it.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if they cannot be made durable.
    fn sync(&mut self) -> Result<Vec<Lsn>>;
    /// \[EXTENSION\] Makes every write durable, before it returns, and
    /// returns the records made durable since `sync` or this last returned,
    /// by position. A state transfer's records are durable before the
    /// database takes the transfer (RULES.md D57).
    ///
    /// # Errors
    ///
    /// As `sync`.
    fn flush(&mut self) -> Result<Vec<Lsn>>;
    /// \[DESIGN\] Begins to make every write given so far durable, and
    /// gives what waits for the disk, which its driver calls with no lock
    /// held (RULES.md D1635). So the driver's ticks, its heartbeats and the
    /// appends of its database go on while a slow disk syncs. `end_sync`
    /// follows once that returns. None, as by default, has the driver sync
    /// at once under its lock (`sync`).
    ///
    /// # Errors
    ///
    /// As `sync`.
    fn begin_sync(&mut self) -> Result<Option<SyncWait>> {
        Ok(None)
    }
    /// \[DESIGN\] Ends the sync begun, its wait returned, and returns as
    /// `sync` does. A record written before it began whose position was
    /// truncated or let go meanwhile waits for the next sync, as the record
    /// written again there may not be durable yet (RULES.md D1636). By
    /// default it returns none.
    fn end_sync(&mut self) -> Vec<Lsn> {
        Vec::new()
    }
    /// \[EXTENSION\] Records that the records through `through`, which it
    /// holds, are committed and its database may be given them (RULES.md
    /// D1413). Opened again, its `Recovered::delivered` has it, as long as
    /// it holds them, and the database recovers through it. Made durable
    /// with the writes after it, by the next sync. \[DESIGN\] A backup's
    /// database is given the records through it only once that sync has
    /// returned (`delivered_durable`, RULES.md D4140). By default nothing is
    /// kept, and the database then recovers from its last checkpoint alone.
    ///
    /// # Errors
    ///
    /// As `persist`.
    fn delivered(&mut self, _through: Lsn) -> Result<()> {
        Ok(())
    }
    /// \[DESIGN\] Through where the delivered entries made durable reach,
    /// as of the last `sync`, `end_sync`, `flush` or `persist_state` that
    /// returned (RULES.md D4140). A crash keeps at least that much, so a
    /// backup's database is given the records through it alone. None, by
    /// default, for a journal that keeps no delivered entry, whose
    /// database recovers from its checkpoint alone, so no delivery waits.
    fn delivered_durable(&self) -> Option<Lsn> {
        None
    }
}

/// \[DESIGN\] What waits for a journal's writes to be durable, apart from
/// its driver's lock (`Journal::begin_sync`, RULES.md D1635).
pub type SyncWait = Box<dyn FnOnce() -> Result<()> + Send>;

/// What the entries of a [`LogJournal`] are called in errors.
const JOURNAL: &str = "replication journal entry";

/// \[EXTENSION\] The tags of a [`LogJournal`]'s entries, never reused.
const RECORD: u8 = 1;
const TRUNCATE: u8 = 2;
const STATE: u8 = 3;
const RETAIN: u8 = 4;
/// \[EXTENSION\] A record marked a reconfiguration (`Journal::mark`).
const MARK: u8 = 5;
/// \[EXTENSION\] The records through a position given the database
/// (`Journal::delivered`, RULES.md D1413).
const DELIVERED: u8 = 6;

/// A configuration as entries and frames carry it, its members, each its
/// number and address.
pub(crate) fn put_configuration(out: &mut Vec<u8>, configuration: &Configuration) {
    out.put_u32(u32::try_from(configuration.len()).unwrap_or(u32::MAX));
    for member in configuration {
        out.put_u32(member.id.0);
        out.put_str(&member.address);
    }
}

/// A configuration read, as `put_configuration` wrote it.
///
/// # Errors
///
/// The reader's, if it ends first.
pub(crate) fn read_configuration(r: &mut Reader<'_>) -> Result<Configuration> {
    let count = r.u32()?;
    let mut configuration = Vec::new();
    for _ in 0..count {
        configuration.push(Member { id: ReplicaId(r.u32()?), address: r.str()? });
    }
    Ok(configuration)
}

/// A mark as entries and frames carry it, the epoch it begins, then its
/// configuration.
pub(crate) fn put_mark(out: &mut Vec<u8>, mark: &Mark) {
    out.put_u64(mark.epoch);
    put_configuration(out, &mark.configuration);
}

/// A mark read, as `put_mark` wrote it.
///
/// # Errors
///
/// The reader's, if it ends first.
pub(crate) fn read_mark(r: &mut Reader<'_>) -> Result<Mark> {
    let epoch = r.u64()?;
    Ok(Mark { epoch, configuration: read_configuration(r)? })
}

/// \[EXTENSION\] A journal kept in a core `Log`. Each write is one record
/// of it, a tag then its fields (`turborel::bytes`).
/// * A record holds its position, whether the mark written just before is
///   its, then its bytes.
/// * A truncation holds the last position kept.
/// * A state holds its bytes.
/// * A retention holds the last position let go.
/// * A mark holds its position, its epoch and its configuration.
/// * A delivery holds the last position given the database.
///
/// Opening it reads them all, in order, as the writes left the journal. A
/// retention, once durable, lets the log's records before the first record
/// kept go (`Log::truncate_before`), so a file log drops its segments
/// before it. That record's mark, written just before it, is kept with it,
/// and a last state written before it is written again first (RULES.md
/// D3500).
pub struct LogJournal {
    log: Arc<dyn Log>,
    /// The log's position of the last entry written and not yet synced.
    unsynced: Option<Lsn>,
    /// The records written and not yet synced, by position.
    waiting: Vec<Lsn>,
    /// \[DESIGN\] The records the sync in flight makes durable, by
    /// position, and the log's position it syncs through (RULES.md D1635).
    flight: (Vec<Lsn>, Option<Lsn>),
    /// \[DESIGN\] Whether a truncation or retention came while a sync was
    /// in flight, so its records wait for the next (RULES.md D1636).
    cut_in_flight: bool,
    /// \[DESIGN\] The log's first entry to keep, written by the last
    /// retention, once what was written is durable (RULES.md D1637).
    cut: Option<Lsn>,
    /// The records made durable and not yet returned by `sync`.
    owed: Vec<Lsn>,
    /// Where in the log the entries of each record held begin, by its
    /// position, those of a record marked as it was written at its mark
    /// (RULES.md D3500).
    written: BTreeMap<u64, Lsn>,
    /// The position the last write marked, if it was a mark, and where in
    /// the log the mark was written. The record written next there is
    /// marked by it.
    marking: Option<(u64, Lsn)>,
    /// \[DESIGN\] The last state written, and where in the log, so a
    /// retention that would let its entry go writes it again (RULES.md
    /// D3500).
    state: Option<(Lsn, Vec<u8>)>,
    /// \[DESIGN\] Through where the delivered entries reach, as written,
    /// as the sync in flight began, and as made durable (RULES.md D4140).
    delivered: (Lsn, Lsn, Lsn),
}

impl LogJournal {
    /// The journal kept in `log`, and what it holds.
    ///
    /// # Errors
    ///
    /// The log's errors reading, and SQLCODE -916 if an entry is malformed,
    /// or writes a record past the position after the last.
    pub fn open(log: Arc<dyn Log>) -> Result<(LogJournal, Recovered)> {
        let mut recovered = Recovered::default();
        let mut places = Places::default();
        for read in log.read_from(Lsn(0)) {
            let (at, entry) = read?;
            apply(&mut recovered, &entry, (at, &mut places))?;
        }
        // A mark written for a record a crash lost is void.
        let last = recovered.first.0.saturating_add(u64::try_from(recovered.records.len()).unwrap_or(u64::MAX));
        recovered.marks.retain(|&marked, _| marked.0 <= last);
        recovered.delivered = recovered.delivered.min(Lsn(last));
        let journal = LogJournal {
            log,
            unsynced: None,
            waiting: Vec::new(),
            flight: (Vec::new(), None),
            cut_in_flight: false,
            cut: None,
            owed: Vec::new(),
            written: places.written,
            marking: None,
            state: places.state.zip(recovered.state.clone()),
            delivered: (recovered.delivered, recovered.delivered, recovered.delivered),
        };
        Ok((journal, recovered))
    }

    /// Writes `entry`.
    fn write(&mut self, entry: &[u8]) -> Result<()> {
        self.unsynced = Some(self.log.append(entry)?);
        Ok(())
    }

    /// Syncs what was written, if anything was, the writes of a sync in
    /// flight among them. Then the log before the first entry the last
    /// retention keeps is let go.
    fn sync_writes(&mut self) -> Result<()> {
        if let Some(through) = self.unsynced.or(self.flight.1) {
            self.log.sync(through)?;
            self.unsynced = None;
        }
        if let Some(kept) = self.cut.take() {
            self.log.truncate_before(kept)?;
        }
        self.owed.append(&mut self.flight.0);
        self.owed.append(&mut self.waiting);
        self.cut_in_flight = false;
        self.delivered.2 = self.delivered.0;
        Ok(())
    }

    /// \[DESIGN\] Writes the last state again, if its entry is before
    /// `kept`, the log's first entry a retention keeps. So the cut never
    /// takes the journal's last state, and a member made again after its
    /// whole group stopped at once knows its view, rather than every member
    /// recovering from others that are all recovering too (RULES.md D3500).
    /// The same bytes, written later, recover the same state, and the next
    /// sync makes them durable before it cuts.
    fn keep_state(&mut self, kept: Lsn) -> Result<()> {
        let Some(state) = self.state.as_ref().filter(|(at, _)| *at < kept).map(|(_, state)| state.clone()) else {
            return Ok(());
        };
        let mut entry = vec![STATE];
        entry.extend_from_slice(&state);
        self.write(&entry)?;
        self.state = self.unsynced.map(|at| (at, state));
        Ok(())
    }
}

impl Journal for LogJournal {
    fn durable(&self) -> bool {
        self.log.capabilities().durable
    }

    fn persist(&mut self, at: Lsn, record: &[u8]) -> Result<()> {
        let marked = self.marking.take().filter(|&(marking, _)| marking == at.0);
        let mut entry = vec![RECORD];
        entry.put_u64(at.0);
        entry.put_u8(u8::from(marked.is_some()));
        entry.extend_from_slice(record);
        self.write(&entry)?;
        if let Some(wrote) = self.unsynced {
            self.written.split_off(&at.0);
            self.written.insert(at.0, marked.map_or(wrote, |(_, mark)| mark));
        }
        self.waiting.push(at);
        Ok(())
    }

    fn truncate(&mut self, after: Lsn) -> Result<()> {
        let mut entry = vec![TRUNCATE];
        entry.put_u64(after.0);
        self.written.split_off(&after.0.saturating_add(1));
        self.marking = None;
        self.cut_in_flight |= !self.flight.0.is_empty();
        self.write(&entry)
    }

    /// The retention is written, and made durable by the next sync before
    /// the log before the first record kept is let go. So the log is never
    /// cut before a journal that does not say so, and no sync waits under
    /// the driver's lock for it (RULES.md D1637). The last state is
    /// written again past the cut if it is before it (RULES.md D3500).
    fn retain(&mut self, through: Lsn) -> Result<()> {
        let mut entry = vec![RETAIN];
        entry.put_u64(through.0);
        self.marking = None;
        self.write(&entry)?;
        self.cut_in_flight |= !self.flight.0.is_empty();
        self.written = self.written.split_off(&through.0.saturating_add(1));
        // [DESIGN] RULES.md D4315. One that lets every record go keeps the
        // log from its own entry, so the log is cut all the same.
        if let Some(kept) = self.written.values().next().copied().or(self.unsynced) {
            self.keep_state(kept)?;
            self.cut = Some(kept);
        }
        Ok(())
    }

    fn mark(&mut self, at: Lsn, mark: &Mark) -> Result<()> {
        let mut entry = vec![MARK];
        entry.put_u64(at.0);
        put_mark(&mut entry, mark);
        self.write(&entry)?;
        self.marking = self.unsynced.map(|wrote| (at.0, wrote));
        Ok(())
    }

    fn persist_state(&mut self, state: &[u8]) -> Result<()> {
        let mut entry = vec![STATE];
        entry.extend_from_slice(state);
        self.marking = None;
        self.write(&entry)?;
        self.state = self.unsynced.map(|at| (at, state.to_vec()));
        self.sync_writes()
    }

    /// Every write made durable, as a file log syncs when `sync` is asked.
    fn sync(&mut self) -> Result<Vec<Lsn>> {
        self.sync_writes()?;
        Ok(std::mem::take(&mut self.owed))
    }

    fn flush(&mut self) -> Result<Vec<Lsn>> {
        self.sync()
    }

    /// The records written so far are in flight, and the wait syncs the
    /// log through the last entry written, then lets go of what the last
    /// retention cut.
    fn begin_sync(&mut self) -> Result<Option<SyncWait>> {
        self.flight.0.append(&mut self.waiting);
        let through = self.unsynced.take();
        self.flight.1 = through.or(self.flight.1);
        let cut = self.cut.take();
        self.delivered.1 = self.delivered.0;
        let log = Arc::clone(&self.log);
        Ok(Some(Box::new(move || {
            if let Some(through) = through {
                log.sync(through)?;
            }
            cut.map_or(Ok(()), |kept| log.truncate_before(kept))
        })))
    }

    fn end_sync(&mut self) -> Vec<Lsn> {
        let mut flown = std::mem::take(&mut self.flight.0);
        self.flight.1 = None;
        self.delivered.2 = self.delivered.2.max(self.delivered.1);
        if std::mem::take(&mut self.cut_in_flight) {
            flown.append(&mut self.waiting);
            self.waiting = flown;
        } else {
            self.owed.append(&mut flown);
        }
        std::mem::take(&mut self.owed)
    }

    fn delivered(&mut self, through: Lsn) -> Result<()> {
        let mut entry = vec![DELIVERED];
        entry.put_u64(through.0);
        self.write(&entry)?;
        self.delivered.0 = self.delivered.0.max(through);
        Ok(())
    }

    fn delivered_durable(&self) -> Option<Lsn> {
        Some(self.delivered.2)
    }
}

/// Where in the log a journal opened found what it keeps track of.
#[derive(Default)]
struct Places {
    /// Where the entries of each record held begin, as `LogJournal` keeps it.
    written: BTreeMap<u64, Lsn>,
    /// The position the last mark was for, where it was written, and the
    /// mark, until a record is read.
    mark: Option<(u64, Lsn, Mark)>,
    /// Where the last state was written.
    state: Option<Lsn>,
    /// Whether a record was read, so where the journal begins is known.
    begun: bool,
    /// The last position a retention read let go (RULES.md D4315).
    retained: u64,
}

/// A RETAIN entry applied. The records through `through` are let go, and
/// the journal begins after it, if that is past where it begins.
///
/// \[DESIGN\] RULES.md D3800. One at or before where it begins tells
/// nothing. A retention keeps the log from the first record it keeps, so
/// the retentions written after that record's entry and before its own
/// are read after it, the journal then known to begin later. No retention
/// moves the journal back, as nothing begins the log again before where it
/// was let go (`vr/transfer.rs`).
fn retain(recovered: &mut Recovered, written: &mut BTreeMap<u64, Lsn>, through: u64) {
    if through > recovered.first.0 {
        let gone = usize::try_from(through.saturating_sub(recovered.first.0)).unwrap_or(usize::MAX).min(recovered.records.len());
        recovered.records.drain(..gone);
        recovered.first = Lsn(through);
        recovered.marks = recovered.marks.split_off(&Lsn(through.saturating_add(1)));
        *written = written.split_off(&through.saturating_add(1));
    }
}

/// A TRUNCATE entry applied. The records after `after` are removed.
///
/// \[DESIGN\] RULES.md D4312. Where the log was cut, the journal is taken
/// to begin before the first record read (`record`). A view change may
/// have truncated past it and written the records after `after` again, so
/// a truncation before that guess moves it back to `after`. One below a
/// retention read is refused (`apply`, D4315), and the retention that cut
/// the log, written after the records it keeps, is read later.
fn truncate(recovered: &mut Recovered, written: &mut BTreeMap<u64, Lsn>, after: u64) {
    recovered.records.truncate(usize::try_from(after.saturating_sub(recovered.first.0)).unwrap_or(usize::MAX));
    recovered.first = recovered.first.min(Lsn(after));
    recovered.marks.retain(|&marked, _| marked.0 <= after);
    recovered.delivered = recovered.delivered.min(Lsn(after));
    written.split_off(&after.saturating_add(1));
}

/// A RECORD entry applied, written at `at` of the log, its tag read.
fn record(recovered: &mut Recovered, r: &mut Reader<'_>, (at, places): (Lsn, &mut Places)) -> Result<()> {
    let position = r.u64()?;
    let marked = flag(r)?;
    // The log's first record, the entries before it let go with the
    // records they wrote. The journal begins before it. A record after
    // follows the one before, or the truncation or retention since.
    if !places.begun && position > recovered.first.0.saturating_add(1) {
        recovered.first = Lsn(position.saturating_sub(1));
    }
    places.begun = true;
    let kept = position.checked_sub(recovered.first.0).and_then(|n| n.checked_sub(1)).and_then(|n| usize::try_from(n).ok());
    let kept = kept.filter(|&n| n <= recovered.records.len());
    let kept = kept.ok_or_else(|| r.corrupt("it writes a record past the position after the last, or one let go"))?;
    recovered.records.truncate(kept);
    recovered.records.push(crate::Record::from(r.rest()));
    // A mark at this position is the record's if the record says
    // so, written just after it. Another's record there, written
    // after a crash lost the one marked, is unmarked. The records
    // after, let go, take their marks.
    recovered.marks.retain(|&at_mark, _| at_mark.0 < position || (at_mark.0 == position && marked));
    // A record marked as it was written begins at its mark, so a
    // retention keeping it keeps the mark, then the log's first entry,
    // read before the journal knew where it began (RULES.md D3500).
    let pending = places.mark.take().filter(|(of, _, _)| marked && *of == position);
    let begins = pending.map_or(at, |(_, written, mark)| {
        recovered.marks.insert(Lsn(position), mark);
        written
    });
    places.written.split_off(&position);
    places.written.insert(position, begins);
    Ok(())
}

/// `recovered` as the entry `entry`, written at `at` of the log, leaves
/// it. `places` is where in the log what the journal keeps track of was
/// written.
fn apply(recovered: &mut Recovered, entry: &[u8], (at, places): (Lsn, &mut Places)) -> Result<()> {
    let mut r = Reader::new(entry, JOURNAL);
    match r.u8()? {
        RECORD => record(recovered, &mut r, (at, places))?,
        TRUNCATE => {
            let after = r.u64()?;
            r.finish()?;
            (after >= places.retained).then_some(()).ok_or_else(|| r.corrupt("it truncates records a retention let go"))?;
            truncate(recovered, &mut places.written, after);
        }
        DELIVERED => {
            let through = r.u64()?;
            r.finish()?;
            recovered.delivered = recovered.delivered.max(Lsn(through));
        }
        MARK => {
            let marked = Lsn(r.u64()?);
            let mark = read_mark(&mut r)?;
            r.finish()?;
            places.mark = Some((marked.0, at, mark.clone()));
            // A mark for the record written next is kept until that is
            // read, which says whether it is its.
            let last = recovered.first.0.saturating_add(u64::try_from(recovered.records.len()).unwrap_or(u64::MAX));
            if marked > recovered.first && marked.0 <= last.saturating_add(1) {
                recovered.marks.insert(marked, mark);
            }
        }
        RETAIN => {
            let through = r.u64()?;
            r.finish()?;
            places.retained = places.retained.max(through);
            retain(recovered, &mut places.written, through);
        }
        STATE => {
            recovered.state = Some(r.rest().to_vec());
            places.state = Some(at);
        }
        _ => return Err(r.corrupt("its tag is of no entry known")),
    }
    Ok(())
}

/// A flag read, 0 or 1.
///
/// # Errors
///
/// SQLCODE -916 if it is another byte.
fn flag(r: &mut Reader<'_>) -> Result<bool> {
    match r.u8()? {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(r.corrupt("its flag is neither 0 nor 1")),
    }
}
