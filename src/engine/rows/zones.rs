//! \[DESIGN\] A row store table's zone maps (RULES.md D31). A zone covers a
//! block of `ZONE_ROWS` row ids. Of each column kept it holds the least and
//! greatest value not null its rows hold, and whether one is null. A scan
//! told conditions (`TableStorage::scan_where`) reads only the blocks whose
//! rows they may match. Row ids never move, so a zone is not touched as
//! leaves split or are taken out.
//!
//! A zone covers every version of its rows a snapshot may read. A write
//! widens it once the write is made, before it is committed. Nothing else
//! changes it but the database's maintenance thread
//! (`TableStorage::maintain`). That thread narrows a zone an update or a
//! deletion left wider than its rows. It sums the zone up again from its
//! rows' newest versions once each is committed at or before the horizon,
//! so no reader reads an older one and no older version is read back. A
//! write meanwhile counts a change of the zone, and the sum is then thrown
//! away. A zone is never narrower than its rows, at most wider.
//!
//! A write leaves a zone stale only where the version it replaced may have
//! been all that reached a bound, or the one null (`Zones::loosened`,
//! RULES.md D476). It is stale only in the columns it may be wider in, and
//! a sum up reads those columns alone (`zones/loose.rs`, RULES.md D770).
//!
//! A change undone narrows nothing. A version put back widens its zone as a
//! write does. A row an insert added, taken out as the insert is undone,
//! leaves its zone stale, for the maintenance thread to narrow.
//!
//! Each zone also knows whether every row of it is visible to every reader
//! (`Slot::visible`), as an index-only scan asks
//! (`TableStorage::visible_to_all`, RULES.md D34). That holds when every
//! row's newest version is committed at or before the horizon, none is a
//! deletion, and no version it superseded is left to collect
//! (`Slot::pending`). A write makes the zone not visible before its index
//! entries are written, so a reader that finds a new entry finds its zone
//! not visible. The write leaves the zone unsettled, and the maintenance
//! thread settles it (`zones/visible.rs`). A collection that leaves none of
//! a zone's versions to collect, or takes out a deletion, unsettles it
//! again. A version whose index entries it could not take back stays to
//! collect until they are (`TableStorage::taken_back`).
//!
//! Once a pass of the maintenance thread has looked at every zone due, the
//! zones rest for `REST` and ask for no maintenance. So writes going on
//! cost one pass over the zones they changed each `REST`, not one a write.
//! A zone due again soon after it was looked at waits twice as long each
//! time, to a limit (`zones/summed.rs`, RULES.md D771).
//!
//! Zones are kept in memory, and saved with the table's pages at each
//! checkpoint (`zones/saved.rs`). A table opened knows the zones its last
//! checkpoint saved, and reads the others whole until the maintenance
//! thread has summed each up. A zone saved settled visible opens so, and
//! every other opens unsettled, in tables that keep no column too (RULES.md
//! D1163). The thread sums them up only once a zone of the table is asked
//! for after it opens, so a start costs no pass over a table nothing reads
//! (`zones/cold.rs`, RULES.md D1212). The columns kept are numbers,
//! booleans, datetimes, intervals, and character strings of at most `SHORT`
//! characters, so a zone takes a few bytes of each row.

use std::cmp::Ordering;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Instant;

use super::counted::Live;
use crate::engine::record::RecordFormat;
use crate::spill::WorkAreas;
use crate::storage::{Conjunct, Conjunction, Row, RowId};
use crate::sync::lock_builtin;
use crate::value::{DataType, Value, compare};

/// \[DESIGN\] The row ids of a zone. A thread's block of row ids
/// (`rows/ids.rs`) holds four zones.
pub(super) const ZONE_ROWS: u64 = 1024;

/// The place of the zone of row `id`.
fn zone_at(id: RowId) -> usize {
    usize::try_from(id.checked_div(ZONE_ROWS).unwrap_or(0)).unwrap_or(usize::MAX)
}
/// \[DESIGN\] The longest character string a zone keeps the bounds of.
const SHORT: u32 = 32;
/// \[DESIGN\] The most zones the planner looks at for a scan's share.
const SAMPLED: usize = 256;
/// \[DESIGN\] The most zones one call of the maintenance thread sums up.
const MOST_SUMMED: usize = 64;

/// What a write replaced of a row, for its zone (`Zones::widen`).
#[derive(Debug, Clone, Copy)]
pub(super) enum Replaced<'r> {
    /// Nothing, as the row is new.
    Nothing,
    /// A version whose values are not known, so the zone may be wider
    /// than its rows from now.
    Unknown,
    /// The row's newest version, holding these values of the columns kept.
    Row(&'r Row),
    /// As `Row`, of a table that has frozen rows or held a group. The
    /// version may have been read from a group, and such a table's zones
    /// are of its tree's rows alone. So its values are not taken to lie
    /// within the zone's bounds (`Zone::hold_changed`).
    Outside(&'r Row),
}

/// A zone. Of each column kept, it holds its least and greatest value not
/// null, and whether one is null.
#[derive(Debug, Clone, Default)]
struct Zone {
    bounds: Vec<Option<(Value, Value)>>,
    nulls: Vec<bool>,
    /// Its rows, as inserts count them and a sum up counts the newest. A
    /// deletion takes none away until its zone is summed up.
    rows: u32,
    /// Its changes. A sum made over one is thrown away.
    changes: u64,
    /// Of each column kept, by its place, whether its bounds or null may
    /// be wider than its rows, a bit each (`zones/loose.rs`). The zone is
    /// stale if any bit is set, and every bit is set while it is not known.
    loose: u64,
    /// Whether its bounds are known at all.
    known: bool,
    /// Whether its rows' visibility is to be settled (`Slot::visible`).
    unsettled: bool,
    /// Of a zone summed up, what its rows showed of their visibility.
    seen: Seen,
    /// When the maintenance thread last looked at it, in nanoseconds
    /// after the zones were made, and how long after that it is not
    /// looked at again (`zones/summed.rs`).
    looked: Option<u64>,
    wait: u64,
}

/// A zone as its table holds it, locked alone, so writers of different
/// blocks of row ids, as threads are given (`rows/ids.rs`), do not wait for
/// one another. Beside it is what is read of it without its lock.
#[derive(Default)]
pub(super) struct Slot {
    zone: Mutex<Zone>,
    /// The zones' count of settlings as every row of it was last settled
    /// visible to every reader, 0 while one is not (`zones/visible.rs`).
    visible: AtomicU64,
    /// The versions its rows' commits superseded not yet collected, with
    /// their index entries.
    pending: AtomicU64,
}

/// \[DESIGN\] A table's zone maps.
pub(super) struct Zones {
    /// The columns kept, by their places in a row.
    kept: Vec<usize>,
    /// The zones, by the first row id of each over `ZONE_ROWS`, found
    /// with no lock (`zones/grown.rs`, RULES.md D860).
    slots: Grown<Slot>,
    /// Of each `SEGMENT_ZONES` zones, whether one changed since they were
    /// last saved (`zones/saved.rs`).
    dirty: Grown<AtomicBool>,
    /// Held while zones are added.
    growing: Mutex<()>,
    /// Zones made for row ids below this are not known until summed up.
    unknown_below: AtomicU64,
    /// Whether zones are kept. They are not until one is asked for
    /// (`zones/cold.rs`, RULES.md D868).
    warm: AtomicBool,
    /// Whether a zone was asked for since the table was made or opened.
    /// Until one is, a table opened has none summed up (RULES.md D1212).
    asked: AtomicBool,
    /// Whether the table was opened, its zones due then held back until
    /// one is asked for. Only such a table tells of its first ask.
    held: AtomicBool,
    /// The work areas its store is attached to, once it is, which are
    /// told of the first ask (`spill/asks.rs`).
    work: Arc<RwLock<Option<Arc<WorkAreas>>>>,
    /// The table's row ids given so far, as one past the last.
    given: Arc<AtomicU64>,
    /// The versions superseded while the table was cold, not yet collected.
    owed: Live,
    /// The zones stale or not known.
    stale: AtomicUsize,
    /// The zones unsettled.
    unsettled: AtomicUsize,
    /// How many times a zone was settled visible, from 1.
    settles: AtomicU64,
    /// The zone a sum up looks from, so zones a reader keeps stale do not
    /// keep the others waiting.
    next_sum: AtomicUsize,
    /// The zones looked at since the zones last rested (`REST`).
    swept: AtomicUsize,
    /// When the zones were made, and the nanoseconds after it until which
    /// they are not due, 0 for none (`REST`).
    born: Instant,
    rest_until: AtomicU64,
    /// The records of a zone's least and greatest values, of the columns
    /// kept, as they are saved.
    format: RecordFormat,
    /// Where they are saved, if they are. They are not for a table that
    /// keeps none, nor once it is dropped (`zones/saved.rs`).
    place: Mutex<Option<Place>>,
    /// The page listing the pages they are saved in, 0 for none. Its meta
    /// page names it.
    directory: u64,
}

/// Whether a table of columns of `types` keeps zones of any, unless it
/// keeps none at all.
pub(super) fn keeps_any(types: &[DataType]) -> bool {
    types.iter().any(kept)
}

/// Whether a column of type `t` is kept.
fn kept(t: &DataType) -> bool {
    match t {
        DataType::Character { length, .. } | DataType::Varying { length, .. } => *length <= SHORT,
        DataType::Exact { .. }
        | DataType::Approximate { .. }
        | DataType::DecFloat { .. }
        | DataType::Boolean
        | DataType::Date
        | DataType::Time { .. }
        | DataType::Timestamp { .. }
        | DataType::Interval(_) => true,
        DataType::Distinct(d) => kept(&d.source),
        DataType::Binary { .. }
        | DataType::VarBinary { .. }
        | DataType::Lob { .. }
        | DataType::Array(_)
        | DataType::Multiset(_)
        | DataType::Structured(_)
        | DataType::Reference(_)
        | DataType::Row(_)
        | DataType::Json
        | DataType::Extension(_)
        | DataType::Xml(_) => false,
    }
}

/// `bounds` widened to hold `v`.
fn widened(bounds: &mut Option<(Value, Value)>, v: &Value) {
    match bounds {
        None => *bounds = Some((v.clone(), v.clone())),
        Some((least, greatest)) => {
            if compare(v, least) == Some(Ordering::Less) {
                *least = v.clone();
            }
            if compare(v, greatest) == Some(Ordering::Greater) {
                *greatest = v.clone();
            }
        }
    }
}

impl Zone {
    /// A zone of no row, known or not. A known one is settled. One not known
    /// is to be summed up and settled. Its bounds and nulls are made as it
    /// first holds a row, so a zone of none, as those of a column store
    /// table's frozen rows are once summed up, takes no memory for them.
    fn empty(known: bool) -> Zone {
        let loose = if known { 0 } else { ALL };
        Zone {
            bounds: Vec::new(),
            nulls: Vec::new(),
            rows: 0,
            changes: 0,
            loose,
            known,
            unsettled: !known,
            seen: Seen::Visible,
            looked: None,
            wait: 0,
        }
    }

    /// Whether it may be wider than its rows, or is not known at all.
    fn stale(&self) -> bool {
        self.loose != 0
    }
}

impl Zones {
    /// The zone maps of a table of columns of `types`, of no row yet. None
    /// are kept unless `keeping`. They are saved at `place`, its directory
    /// page, if given.
    pub(super) fn new(types: &[DataType], keeping: bool, place: Option<Place>) -> Zones {
        let kept_columns: Vec<usize> =
            if keeping { types.iter().enumerate().filter(|(_, t)| kept(t)).map(|(c, _)| c).collect() } else { Vec::new() };
        let kept_types: Vec<DataType> = kept_columns.iter().filter_map(|&c| types.get(c).cloned()).collect();
        let place = place.filter(|_| !kept_columns.is_empty());
        Zones {
            kept: kept_columns,
            slots: Grown::default(),
            dirty: Grown::default(),
            growing: Mutex::new(()),
            unknown_below: AtomicU64::new(0),
            warm: AtomicBool::new(false),
            asked: AtomicBool::new(false),
            held: AtomicBool::new(false),
            work: Arc::default(),
            given: Arc::default(),
            owed: Live::new(),
            stale: AtomicUsize::new(0),
            unsettled: AtomicUsize::new(0),
            settles: AtomicU64::new(1),
            next_sum: AtomicUsize::new(0),
            swept: AtomicUsize::new(0),
            born: Instant::now(),
            rest_until: AtomicU64::new(0),
            format: RecordFormat::new(&kept_types),
            directory: place.as_ref().map_or(0, |p| p.directory.0),
            place: Mutex::new(place),
        }
    }

    /// The zones, of a table whose row ids given so far are below `given`.
    pub(super) fn over(mut self, given: Arc<AtomicU64>) -> Zones {
        self.given = given;
        self
    }

    /// The zones, their first ask told to `work`, its store's work areas.
    pub(super) fn telling(mut self, work: Arc<RwLock<Option<Arc<WorkAreas>>>>) -> Zones {
        self.work = work;
        self
    }

    /// The page listing the pages they are saved in, 0 for none.
    pub(super) fn directory(&self) -> u64 {
        self.directory
    }

    /// Notes zone `at` changed since its segment was saved. The flag is
    /// written only if clear. Every write to the table notes a change, and
    /// one flag stands for many zones, so a flag already set is only read
    /// and its cache line stays shared between the writers. A save clears
    /// it before it reads the zones (`zones/saved.rs`), so a change it did
    /// not read finds it clear and sets it.
    fn changed(&self, at: usize) {
        let flag = self.dirty.get(at.checked_div(SEGMENT_ZONES).unwrap_or(0));
        if let Some(flag) = flag.filter(|flag| !flag.load(AtomicOrdering::Acquire)) {
            flag.store(true, AtomicOrdering::Release);
        }
    }

    /// Adds the zone `zone` under `growing`, and notes its segment changed.
    /// It is visible if settled, as one of no row is. It answers whether it
    /// was added.
    fn push(&self, zone: Zone) -> bool {
        let pushed = self.slots.push(|slot| {
            slot.visible.store(u64::from(!zone.unsettled), AtomicOrdering::Release);
            *lock_builtin(&slot.zone) = zone;
        });
        let mut flagged = pushed;
        while flagged && self.dirty.len().saturating_mul(SEGMENT_ZONES) < self.slots.len() {
            flagged = self.dirty.push(|flag| flag.store(true, AtomicOrdering::Release));
        }
        self.changed(self.slots.len().saturating_sub(1));
        pushed
    }

    /// Adds zones until there is a zone `at`, each of no row yet.
    fn grow_to(&self, at: usize) {
        let _growing = lock_builtin(&self.growing);
        let mut added = true;
        while added && self.slots.len() <= at {
            let first = u64::try_from(self.slots.len()).unwrap_or(u64::MAX).saturating_mul(ZONE_ROWS);
            let known = first >= self.unknown_below.load(AtomicOrdering::Acquire);
            added = self.push(Zone::empty(known));
            if added && !known {
                self.stale.fetch_add(1, AtomicOrdering::AcqRel);
                self.unsettled.fetch_add(1, AtomicOrdering::AcqRel);
            }
        }
    }

    /// Widens the zone of row `id` to hold `row` once it is written, and
    /// takes out the version it `replaced`. The columns this may leave
    /// wider than its rows are marked loose (`Zones::loosened`). The zone
    /// is found with no lock, and locked alone (RULES.md D860). Of a cold
    /// table nothing is done (`zones/cold.rs`).
    pub(super) fn widen(&self, id: RowId, row: Option<&Row>, replaced: Replaced<'_>) {
        if self.cold() {
            return;
        }
        let at = zone_at(id);
        if self.slots.get(at).is_none() {
            self.grow_to(at);
        }
        let Some(slot) = self.slots.get(at) else { return };
        self.change(slot, &mut lock_builtin(&slot.zone), (row, replaced));
        self.changed(at);
    }

    /// Marks the zone of row `id` stale, as an insert of it is undone. With
    /// the row taken out, the zone may be wider than its rows.
    pub(super) fn undone(&self, id: RowId) {
        self.widen(id, None, Replaced::Unknown);
    }

    /// `widen`'s change of `zone`, the zone of `slot`, under its lock. The
    /// zone is not visible from now, before the row's index entries are
    /// written, and is unsettled. A sum up settles it under the same lock,
    /// so none settles it visible over the change.
    fn change(&self, slot: &Slot, zone: &mut Zone, (row, replaced): (Option<&Row>, Replaced<'_>)) {
        zone.changes = zone.changes.saturating_add(1);
        // Written only if set, under the zone's lock, as a sum up sets it. A
        // flag already clear is only read, so writers of zones side by side
        // do not pass its cache line from one to the next.
        let flag = &slot.visible;
        if flag.load(AtomicOrdering::Acquire) != 0 {
            flag.store(0, AtomicOrdering::Release);
        }
        if !zone.unsettled {
            zone.unsettled = true;
            self.unsettled.fetch_add(1, AtomicOrdering::AcqRel);
        }
        if matches!(replaced, Replaced::Nothing) {
            zone.rows = zone.rows.saturating_add(1);
        }
        let was_stale = zone.stale();
        let (loose, unchanged) = self.loosened(zone, row, replaced);
        zone.loose |= loose;
        if let Some(row) = row {
            zone.hold_changed(self.kept.len(), self.kept.iter().map(|&c| row.get(c).unwrap_or(&Value::Null)), unchanged);
        }
        if !was_stale && zone.stale() {
            self.stale.fetch_add(1, AtomicOrdering::AcqRel);
        }
    }

    /// The ranges of row ids a scan told `conditions` reads, in order, each
    /// from its first id up to, not including, its end, if it has one.
    pub(super) fn ranges(&self, conditions: Option<&Conjunction>) -> Vec<(RowId, Option<RowId>)> {
        let all = vec![(0, None)];
        let (Some(conditions), false) = (conditions, self.kept.is_empty()) else { return all };
        let tests = prepared(conditions, &self.kept);
        if tests.iter().all(|test| matches!(test, Test::Any)) {
            return all;
        }
        // Asked by a scan they may prune for, so they are kept from now on.
        self.warm();
        let mut ranges: Vec<(RowId, Option<RowId>)> = Vec::new();
        // Of the zones there are now. A row of one added meanwhile is past
        // them.
        let zones = self.slots.len();
        let mut bounds = Vec::new();
        for (at, slot) in self.slots.first(zones).enumerate() {
            if passes(&lock_builtin(&slot.zone), &tests, &mut bounds) {
                joined(&mut ranges, at);
            }
        }
        past(&mut ranges, zones);
        ranges
    }

    /// The share of the rows a scan told `conditions` reads
    /// (`TableStorage::scan_share`). It counts the rows of the zones it
    /// reads, those not known among them, as blocks of row ids are not as
    /// full as one another. It looks at `SAMPLED` zones at most, evenly
    /// apart, so planning costs no more as a table grows. It is the whole
    /// table if no zone looked at holds a row. A share is never less than
    /// one zone of those looked at, because the zones a sample passed over
    /// may hold the rows asked for (RULES.md D838). A zone none of whose
    /// rows may match now may also hold rows written later, which a plan
    /// kept for later executions reads (D839).
    pub(super) fn share(&self, conditions: &Conjunction) -> f64 {
        let zones = self.slots.len();
        if self.kept.is_empty() || zones == 0 {
            return 1.0_f64;
        }
        let tests = prepared(conditions, &self.kept);
        let step = zones.div_ceil(SAMPLED).max(1);
        let (mut all, mut read_rows, mut sampled) = (0.0_f64, 0.0_f64, 0.0_f64);
        let mut bounds = Vec::new();
        for slot in self.slots.first(zones).step_by(step) {
            sampled += 1.0_f64;
            let zone = lock_builtin(&slot.zone);
            // A zone not known holds as many rows as a block may.
            let rows = if zone.known { f64::from(zone.rows) } else { f64::from(u32::try_from(ZONE_ROWS).unwrap_or(u32::MAX)) };
            all += rows;
            if passes(&zone, &tests, &mut bounds) {
                read_rows += rows;
            }
        }
        if all <= 0.0_f64 {
            return 1.0_f64;
        }
        (read_rows / all).max(1.0_f64 / sampled)
    }

    /// Whether a zone is stale or not known, or unsettled.
    pub(super) fn due(&self) -> bool {
        self.stale.load(AtomicOrdering::Acquire) > 0 || self.unsettled.load(AtomicOrdering::Acquire) > 0
    }
}

/// Adds the row ids of zone `at` to `ranges`, joined to the last if it goes
/// on from it.
fn joined(ranges: &mut Vec<(RowId, Option<RowId>)>, at: usize) {
    let first = u64::try_from(at).unwrap_or(u64::MAX).saturating_mul(ZONE_ROWS);
    let end = first.saturating_add(ZONE_ROWS);
    if let Some((_, Some(last))) = ranges.last_mut().filter(|r| r.1 == Some(first)) {
        *last = end;
    } else {
        ranges.push((first, Some(end)));
    }
}

/// Adds to `ranges` the row ids past the last of `zones` zones, of rows
/// written as a scan begins.
fn past(ranges: &mut Vec<(RowId, Option<RowId>)>, zones: usize) {
    let first = u64::try_from(zones).unwrap_or(u64::MAX).saturating_mul(ZONE_ROWS);
    ranges.push((first, None));
}

/// How a zone is tested for one conjunct, prepared once for every zone.
enum Test<'c> {
    /// It reads a column not kept, so every zone may match.
    Any,
    /// Of one column, kept at this place.
    One(&'c Conjunct, usize),
    /// Of several, each kept, with each column and its place, and the
    /// bounds' width the conjunct reads, one past its last column.
    Many(&'c Conjunct, Vec<(usize, usize)>, usize),
}

/// The tests of `conditions`, of the columns `kept`.
fn prepared<'c>(conditions: &'c Conjunction, kept: &[usize]) -> Vec<Test<'c>> {
    let place = |column: &usize| kept.iter().position(|k| k == column);
    conditions
        .conjuncts()
        .iter()
        .map(|c| {
            let columns = c.columns();
            let places: Option<Vec<(usize, usize)>> = columns.iter().map(|col| place(col).map(|at| (*col, at))).collect();
            match places.as_deref() {
                None => Test::Any,
                Some(&[(_, at)]) => Test::One(c, at),
                Some(_) => {
                    let places = places.unwrap_or_default();
                    let width = places.iter().map(|&(column, _)| column).max().map_or(0, |last| last.saturating_add(1));
                    Test::Many(c, places, width)
                }
            }
        })
        .collect()
}

/// Whether a row of `zone` may pass each of `tests`. Every row of a zone
/// not known may. A test of several columns lays their bounds out in
/// `bounds`, which the caller keeps from zone to zone so it is allocated
/// once a scan.
fn passes(zone: &Zone, tests: &[Test<'_>], bounds: &mut Vec<Option<(Value, Value)>>) -> bool {
    if !zone.known {
        return true;
    }
    tests.iter().all(|test| match test {
        Test::Any => true,
        Test::One(Conjunct::Null { not: false, .. }, at) => zone.nulls.get(*at).copied().unwrap_or(true),
        Test::One(c, at) => c.may_match_range(zone.bounds.get(*at).and_then(Option::as_ref)),
        Test::Many(c, places, width) => {
            bounds.clear();
            bounds.resize(*width, None);
            for &(column, at) in places {
                if let (Some(slot), Some(b)) = (bounds.get_mut(column), zone.bounds.get(at)) {
                    slot.clone_from(b);
                }
            }
            c.may_match(bounds)
        }
    })
}

mod cold;
mod grown;
mod loose;
mod saved;
mod summed;
mod visible;
mod written;

use grown::Grown;
use loose::ALL;
pub(super) use saved::Place;
use saved::SEGMENT_ZONES;
use visible::Seen;

// Unit tests that zones skip blocks, keep old versions for open readers, are
// known only once summed up after a table is opened or as a checkpoint
// saved them, hold every row written while they are summed up, hold a
// version put back, are narrowed after an insert is undone, and are
// summed up as the undo store is truncated (RULES.md R-TEST-1, R-TEST-7).
#[cfg(test)]
mod tests;
// Unit tests that the zones rest after a pass (RULES.md R-TEST-1, R-TEST-8).
#[cfg(test)]
mod rested;
// Unit tests that a zone is summed up in its loose columns alone, a hot zone
// waits longer, resting zones are left alone unless asked now, and bounds
// hold every row under writes summed up meanwhile (RULES.md R-TEST-1,
// R-TEST-7, R-TEST-8).
#[cfg(test)]
mod costs;
// Unit tests that a table opened has no zone summed up until one is asked
// for (RULES.md R-TEST-1, R-TEST-7, R-TEST-8).
#[cfg(test)]
mod asked;
