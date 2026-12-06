//! \[EXTENSION\] A page node's CLUSTER.DROP_RANGES emptied once its drop
//! is done (RULES.md D3981). The setting is the node's, given by `--set`
//! or the configuration file and kept nowhere (RULES.md D57), so a start
//! would give it again and drop its ranges again, a range made new since
//! under the same number among them. The page node therefore empties it
//! itself, by the path `SET DATABASE ... = DEFAULT` takes, once every
//! range it names is dropped whole, and tells it as the event
//! `Event::DropSettingsEmptied`, naming the ranges.
//!
//! The node keeps a record of its drops in its records (`records`), one
//! line: DROPPING or DROPPED, and the ranges by commas. It is written as
//! the seed's record is (`emptied.rs`), so a crash leaves the record
//! before or the record after.
//!
//! - Before a drop begins, the record says DROPPING and names the ranges
//!   to drop, with those it named already of a drop not done. No drop
//!   runs without it.
//! - Each tick the node's watch looks at the ranges the record says
//!   DROPPING. Once every one is dropped whole, it records DROPPED, then
//!   empties the setting if it names none but those, and tells the event.
//! - A node started with the setting naming only ranges its record says
//!   DROPPED empties it before it takes on any range, and tells the same
//!   event, so a range of one of those numbers that CLUSTER.RANGES names
//!   now is kept, not refused nor dropped.
//!
//! A drop begun is done whole even if the setting no longer names its
//! range. A crash while a range is dropped leaves the record DROPPING, and
//! the node started again drops each range it names, whatever the setting
//! says, each step done again harmlessly (`live.rs`), and empties the
//! setting only once they are dropped. A range of such a drop that
//! CLUSTER.RANGES names is refused until its drop is done.
//!
//! The setting set again while the node runs is a new drop. The record
//! says DROPPED until then, and DROPPING afresh as the new drop begins.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::PoisonError;

use turborel::db::Database;
use turborel::diagnostics::Event;
use turborel::error::{Code, Result, SqlError};

use super::Ranges;
use super::emptied::{read_text, write_text};
use crate::settings::cluster::DROP_RANGES;

/// \[EXTENSION\] The record's name in the node's records.
const RECORD: &str = "drop";
/// \[DESIGN\] The name the record is written at before it takes the
/// record's place.
const STAGED: &str = "drop.new";
/// \[EXTENSION\] A record's first word while its drop runs.
const DROPPING: &str = "DROPPING";
/// \[EXTENSION\] A record's first word once its drop is done.
const DROPPED: &str = "DROPPED";

/// What a record says: whether its drop is done, and the ranges dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Recorded {
    done: bool,
    ranges: BTreeSet<u64>,
}

impl Recorded {
    /// Its line.
    fn text(&self) -> String {
        let ranges: Vec<String> = self.ranges.iter().map(u64::to_string).collect();
        format!("{} {}\n", if self.done { DROPPED } else { DROPPING }, ranges.join(","))
    }

    /// The record `text` writes, if it writes one.
    fn parse(text: &str) -> Option<Recorded> {
        let mut words = text.split_whitespace();
        let done = match words.next()? {
            DROPPED => true,
            DROPPING => false,
            _ => return None,
        };
        let named = words.next().unwrap_or_default().split(',').filter(|r| !r.is_empty());
        let ranges = named.map(|r| r.parse().ok()).collect::<Option<BTreeSet<u64>>>()?;
        words.next().is_none().then_some(Recorded { done, ranges })
    }
}

/// The record at `path` not one (SQLCODE -916).
fn malformed(path: &Path) -> SqlError {
    let shown = path.display();
    SqlError::new(
        Code::Corrupt,
        format!("[EXTENSION] RULES.md D3981: {shown} is no record of drops; removed, CLUSTER.DROP_RANGES is taken as new"),
    )
}

/// The drops' record of the node's `records`, if there is one.
fn read(records: &Path) -> Result<Option<Recorded>> {
    let path = records.join(RECORD);
    read_text(&path, malformed)?.map(|text| Recorded::parse(&text).ok_or_else(|| malformed(&path))).transpose()
}

/// Writes `recorded` as the drops' record of the node's `records`.
fn write(records: &Path, recorded: &Recorded) -> Result<()> {
    write_text(&records.join(RECORD), STAGED, &recorded.text())
}

/// Empties CLUSTER.DROP_RANGES of `db` if it names `done`'s ranges alone,
/// and tells it, as the module says.
fn emptied(db: &Database, done: &BTreeSet<u64>) -> Result<()> {
    let named: Vec<u64> = super::super::dropped_ranges(db)?;
    if named.is_empty() || !named.iter().all(|r| done.contains(r)) {
        return Ok(());
    }
    db.reset_setting(DROP_RANGES)?;
    db.tell(&Event::DropSettingsEmptied(named));
    Ok(())
}

/// \[EXTENSION\] Empties CLUSTER.DROP_RANGES of a page node's `db` as it
/// starts if it names only ranges the record in `records` says DROPPED,
/// as the module says. It is called before the node's settings are
/// taken, so a range of such a number that CLUSTER.RANGES names is kept.
///
/// # Errors
///
/// As the record cannot be read, SQLCODE -916 if it is no record; SQLCODE
/// -910 if CLUSTER.RANGES names a range of a drop not done, or a setting
/// is malformed.
pub fn drops_before(db: &Database, records: &Path) -> Result<()> {
    let Some(recorded) = read(records)? else { return Ok(()) };
    if recorded.done {
        return emptied(db, &recorded.ranges);
    }
    let kept = super::super::kept_ranges(db)?;
    match kept.iter().find(|r| recorded.ranges.contains(r)) {
        Some(both) => Err(SqlError::new(
            Code::Api,
            format!("[EXTENSION] RULES.md D3981: range {both} is named by CLUSTER.RANGES while its drop is not done"),
        )),
        None => Ok(()),
    }
}

impl Ranges {
    /// The ranges of a drop begun and not done, none if the node keeps no
    /// record.
    ///
    /// # Errors
    ///
    /// As the record cannot be read; SQLCODE -916 if it is no record.
    pub(super) fn drops_unfinished(&self) -> Result<BTreeSet<u64>> {
        let Some(records) = &self.config.records else { return Ok(BTreeSet::new()) };
        let _alone = self.recording.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(read(records)?.filter(|r| !r.done).map(|r| r.ranges).unwrap_or_default())
    }

    /// The ranges to drop, `named` and those of a drop begun and not done,
    /// recorded DROPPING before any is dropped, as the module says.
    ///
    /// # Errors
    ///
    /// As the record cannot be read or written; SQLCODE -916 if it is no
    /// record.
    pub(super) fn drops_begin(&self, named: BTreeSet<u64>) -> Result<BTreeSet<u64>> {
        let Some(records) = &self.config.records else { return Ok(named) };
        let _alone = self.recording.lock().unwrap_or_else(PoisonError::into_inner);
        let begun = read(records)?.filter(|r| !r.done).map(|r| r.ranges).unwrap_or_default();
        let ranges: BTreeSet<u64> = begun.union(&named).copied().collect();
        if ranges != begun {
            write(records, &Recorded { done: false, ranges: ranges.clone() })?;
        }
        Ok(ranges)
    }

    /// \[EXTENSION\] Records the drop done once every range the record
    /// says DROPPING is dropped whole, and then empties the node's
    /// CLUSTER.DROP_RANGES, as the module says. The record is not held
    /// while the setting is emptied, as that tells every plug-in (RULES.md
    /// R-ERR-4).
    ///
    /// # Errors
    ///
    /// As the record cannot be read or written, or the setting emptied;
    /// SQLCODE -916 if it is no record.
    pub(super) fn settle_drops(&self, db: &Database) -> Result<()> {
        let Some(records) = &self.config.records else { return Ok(()) };
        let done = {
            let _alone = self.recording.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(begun) = read(records)?.filter(|r| !r.done) else { return Ok(()) };
            let dropped = self.dropped.lock().unwrap_or_else(PoisonError::into_inner);
            if !begun.ranges.is_subset(&dropped) {
                return Ok(());
            }
            drop(dropped);
            let done = Recorded { done: true, ..begun };
            write(records, &done)?;
            done.ranges
        };
        emptied(db, &done)
    }
}

/// A drop ended where it stands by a test, as a crash of its page node
/// ends it.
#[cfg(test)]
pub(crate) mod cut {
    use std::collections::BTreeSet;
    use std::sync::Mutex;

    /// The ranges whose drop is to crash.
    static CRASHING: Mutex<BTreeSet<u64>> = Mutex::new(BTreeSet::new());

    /// Has the drop of `range` end the watch's thread once its pages are
    /// removed from the store and before its group is dropped, as a crash
    /// of its page node leaves them.
    pub(crate) fn crash(range: u64) {
        CRASHING.lock().unwrap().insert(range);
    }

    /// Whether the drop of `range` is still to crash.
    pub(crate) fn crashing(range: u64) -> bool {
        CRASHING.lock().unwrap().contains(&range)
    }

    /// Ends the thread dropping `range` if `crash` said so, once.
    pub(crate) fn here(range: u64) {
        let crashed = CRASHING.lock().unwrap().remove(&range);
        assert!(!crashed, "the drop of range {range} crashed with its pages removed");
    }
}

#[cfg(test)]
mod tests {
    use turborel_test_support::Scratch;

    use super::super::records;
    use super::*;

    /// Verifies: [EXTENSION] RULES.md D3981. A record of drops is one
    /// line, DROPPING or DROPPED and the ranges, read back as written, and
    /// a line of anything else is no record. Written again, it replaces
    /// the record whole and leaves no staged file.
    #[test]
    fn a_record_of_drops_reads_back_as_written() {
        let scratch = Scratch::new("pages-drop-record");
        let dir = records(&scratch.path("node"));
        assert_eq!(read(&dir).unwrap(), None, "no record yet");
        let dropping = Recorded { done: false, ranges: [3, 2].into() };
        write(&dir, &dropping).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join(RECORD)).unwrap(), "DROPPING 2,3\n");
        assert_eq!(read(&dir).unwrap(), Some(dropping.clone()));
        let dropped = Recorded { done: true, ..dropping };
        write(&dir, &dropped).unwrap();
        assert_eq!(read(&dir).unwrap(), Some(dropped));
        assert!(!dir.join(STAGED).exists(), "no staged file left");
        for text in ["DROPPED 2,x", "DROPPED 2 3", "GONE 2", "SEEDED 00 2", ""] {
            assert_eq!(Recorded::parse(text), None, "{text:?}");
        }
        std::fs::write(dir.join(RECORD), "DROPPING 1,").unwrap();
        assert_eq!(read(&dir).unwrap().map(|r| r.ranges), Some([1].into()), "a comma at the end names nothing");
        std::fs::write(dir.join(RECORD), "LOST").unwrap();
        assert_eq!(read(&dir).unwrap_err().code, Code::Corrupt);
    }
}
