//! A database reopened from its files, its tables and indexes as its
//! image left them, the log replayed where they lack something, and each
//! phase timed (RULES.md D25, D1497).

use std::sync::Arc;
use std::time::{Duration, Instant};

use super::{Mode, Opened, Reopening};
use crate::catalog::IndexDesc;
use crate::db::image::Image;
use crate::db::recovery::{Definitions, Touched};
use crate::db::{Database, MethodMended, OpenPhases, RecoveryReport, State};
use crate::engine::rows::UndoStore;
use crate::error::Result;
use crate::index::Index;
use crate::log::record::Change;
use crate::log::{Log, Lsn, sealed};
use crate::storage::TableStorage;
use crate::txn::{Persistence, Timestamp};

impl Database {
    /// Makes the definitions of `image` again, reopening its tables and
    /// indexes; replays from `log` what the tables lack, if any lacks
    /// something, with a report of it, and mends the indexes reopened where
    /// it touched rows; builds the indexes not reopened. The life of its
    /// store of older row versions `undo` begins past every commit timestamp
    /// a version its files hold, or its recovery writes, may carry (RULES.md
    /// D1546, D1607). The report holds how long the replay, the mending and
    /// the building took.
    pub(super) fn reopen(&self, image: &Image, log: &dyn Log, (mode, undo): (Mode, &UndoStore)) -> Result<Option<RecoveryReport>> {
        let reopening = Reopening {
            tables: image.tables.iter().map(|(name, generation, locator)| ((name.clone(), *generation), locator.clone())).collect(),
            indexes: image.indexes.iter().map(|(name, generation, locator)| ((name.clone(), *generation), locator.clone())).collect(),
            ..Reopening::default()
        };
        self.change(|st| {
            st.reopening = Some(reopening);
            st.install(&image.snapshot)?;
            // [EXTENSION] RULES.md D2985. A record of the log is taken from
            // the image's position on, as the image holds those before.
            st.ran.statement_log.install(&image.snapshot.statement_logs.1, image.through.0);
            // [EXTENSION] RULES.md D3777. Before the replay, whose commits and ends change them.
            st.tx.branches.restore(&image.decided);
            // [EXTENSION] RULES.md D4190. Its range's bounds, before the
            // replay, whose records of them come after.
            if let Some(bounds) = &image.bounds {
                st.jobs.ranging().set_bounds(bounds.clone());
            }
            Ok(())
        })?;
        let snapshot = self.snapshot()?;
        let logged = |s: &&Arc<dyn TableStorage>| s.capabilities().persistence == Persistence::Logged;
        let oldest = snapshot.storage.values().filter(logged).map(|s| s.durable_through()).min().unwrap_or(image.through);
        // Recovery writes the whole log. A following database's files hold
        // no change past where each table is durable (D1607).
        let newest = snapshot.storage.values().filter(logged).map(|s| s.durable_through()).max().unwrap_or(image.through);
        let from = oldest.min(image.start);
        let replayed = !(image.clean && oldest >= log.end());
        // A database recovering reads the commits past its image as its
        // replay reads them, so it reads its log once. One following, or
        // replaying none of it, reads them first (`stamped`).
        let served = replayed && mode == Mode::Serve && from <= image.through;
        let mut stamped =
            if served { image.stamped } else { self.stamped(image, log, if mode == Mode::Serve { log.end() } else { newest })? };
        let replaying = Instant::now();
        let (report, mut touched) = if replayed {
            let (report, touched) = match mode {
                Mode::Serve if served => self.replay_stamping(log, (from, image), &mut stamped)?,
                Mode::Serve => self.replay(&mut log.read_from(from), Definitions::From(image.through))?,
                Mode::Follow => self.replay_to_image(log, from, image.through)?,
            };
            (Some(report), touched)
        } else {
            self.settle_closed_loads(mode)?;
            (None, Touched::default())
        };
        let replay = replaying.elapsed();
        #[cfg(feature = "test-hooks")]
        OPENED_STAMPED.with(|s| s.set(Some(stamped)));
        let mut mended = report.unwrap_or_default();
        let (mend, rebuild, methods) = self.change(|st| {
            let reopened = st.reopening.take().unwrap_or_default();
            // The clock goes first. Rebuilding reads versions, which are
            // seen through the timestamps they were stamped with.
            st.tx.advance_past((image.highest_id, image.highest_timestamp), image.wall);
            st.tx.branches.saw(image.global);
            // A version stamped at or before what its files hold names no
            // older one of this life of the store, and one stamped later
            // does, whatever its ids (RULES.md D1546, D1607).
            undo.begin_life(stamped.saturating_add(1));
            st.tx.holds_stamped(stamped);
            st.settle_indexes(&reopened, &mut touched, &mut mended, mode)
        })?;
        self.mended_now(methods);
        Ok(report.map(|_| RecoveryReport { phases: OpenPhases { replay, mend, rebuild, ..mended.phases }, ..mended }))
    }

    /// Replays `log` from `from`, as `replay` does, raising `stamped` to the
    /// commit timestamp of each commit it reads past `image`, as `stamped`
    /// would find them (RULES.md D1607).
    fn replay_stamping(&self, log: &dyn Log, (from, image): (Lsn, &Image), stamped: &mut Timestamp) -> Result<(RecoveryReport, Touched)> {
        let (encodings, types) = self.openers()?;
        let mut opened = log.read_from(from).map(|read| {
            let (position, bytes) = read?;
            let record = sealed::open(&bytes, &encodings, &types)?;
            if let (Change::Commit { at, .. }, true) = (&record.change, position >= image.through) {
                *stamped = (*stamped).max(*at);
            }
            Ok((position, record))
        });
        self.replay_records(&mut opened, Definitions::From(image.through))
    }

    /// \[DESIGN\] The highest commit timestamp a version its files hold, or
    /// its recovery writes, may carry (RULES.md D1607). It is the one
    /// `image` names, or a commit's the log names after the image and before
    /// `through`.
    fn stamped(&self, image: &Image, log: &dyn Log, through: Lsn) -> Result<Timestamp> {
        let (encodings, types) = self.openers()?;
        let mut stamped = image.stamped;
        for read in log.read_from(image.through) {
            let (position, bytes) = read?;
            if position >= through {
                break;
            }
            if let Change::Commit { at, .. } = sealed::open(&bytes, &encodings, &types)?.change {
                stamped = stamped.max(at);
            }
        }
        Ok(stamped)
    }
}

impl State {
    /// Mends the indexes reopened where the replay touched rows, as
    /// `reopened` says, counting it in `mended`, and builds those not
    /// reopened. How long the mending and the building took, and the
    /// entries each method was given.
    fn settle_indexes(
        &mut self,
        reopened: &Reopening,
        touched: &mut Touched,
        mended: &mut RecoveryReport,
        mode: Mode,
    ) -> Result<(Duration, Duration, Vec<MethodMended>)> {
        let mending = Instant::now();
        // [DESIGN] RULES.md D1584. An index whose structure is logged holds
        // what its records gave it, a transaction's left open too, so only
        // a part of it taking the rows is mended (`State::mended_part`). One
        // whose run of its whole structure a crash cut, its first records
        // synced and its last not, or one a definition replayed made that
        // the replay gave no whole run, is built of its rows. Its run of
        // the whole as the database opens links it again. A copy that will
        // follow keeps a run cut, as the stream brings the rest. One that
        // will serve keeps it begun and follows, and the index rebuild job
        // builds it once the database serves (RULES.md D4288).
        let cut = |n: &String, i: &Arc<dyn Index>| built_of_rows(i.whole_run(), reopened.replayed.contains(n), mode);
        let (mut linked, mut torn) = (Vec::new(), Vec::new());
        for (n, i) in self.indexes.iter().filter(|(_, i)| i.logs_structure()) {
            if cut(n, i) { torn.push(n.clone()) } else { linked.push(n.clone()) }
        }
        let deferred = |n: &String| mode == Mode::Serve && torn.contains(n);
        for (_, index) in self.indexes.iter().filter(|(n, _)| deferred(n)) {
            index.begin_run();
            index.follow(true);
        }
        let logs = |ix: &IndexDesc| linked.contains(&ix.name);
        let rebuilt = |ix: &IndexDesc| !deferred(&ix.name) && (reopened.rebuilds(ix, logs(ix)) || torn.contains(&ix.name));
        let kept = |ix: &IndexDesc| !rebuilt(ix) && !deferred(&ix.name) && !reopened.whole(ix, logs(ix));
        let methods = self.mend_indexes(touched, kept, mended)?;
        let building = Instant::now();
        self.rebuild_indexes_where(rebuilt)?;
        self.fill_unlogged_parts(&reopened.replayed, &|ix| reopened.whole(ix, logs(ix)))?;
        Ok((building.duration_since(mending), building.elapsed(), methods))
    }
}

/// \[DESIGN\] (RULES.md D1584) Whether recovery builds of its rows an
/// index whose structure the log holds. `run` is none if the replay gave
/// it no run of its whole, else whether that run ended. `replayed` is
/// whether a replayed definition made it, and `mode` how the database
/// opens. A run a crash cut is built of its rows to serve, and
/// kept to follow, as the stream brings the rest. An index a replayed
/// definition made with no run is built of its rows.
fn built_of_rows(run: Option<bool>, replayed: bool, mode: Mode) -> bool {
    match run {
        Some(ended) => mode == Mode::Serve && !ended,
        None => replayed,
    }
}

impl Reopening {
    /// Whether index `ix` is built anew as the database opens, not mended.
    /// It is if it could not be reopened, or its table was made again by a
    /// definition replayed, unless it is `whole`.
    pub(in crate::db) fn rebuilds(&self, ix: &IndexDesc, linked: bool) -> bool {
        (self.unbuilt.contains(&ix.name) || self.made.contains(&ix.table)) && !self.whole(ix, linked)
    }

    /// \[DESIGN\] (RULES.md D1584) Whether index `ix`, whose structure the
    /// log holds if `linked`, was made by a definition replayed, so the
    /// replay applied every record of its structure after it, a run of its
    /// whole first. It is neither built again nor mended, and only its part
    /// taking the rows, made empty with it, is filled.
    pub(in crate::db) fn whole(&self, ix: &IndexDesc, linked: bool) -> bool {
        linked && self.replayed.contains(&ix.name)
    }
}

impl Opened {
    /// As it is, with how long reading the catalog and recording the image
    /// again took, if it recovered (RULES.md D1497).
    pub(super) fn timed(self, catalog: Duration, image: Duration) -> Opened {
        match self {
            Opened::Recovered(mut report) => {
                report.phases = OpenPhases { catalog, image, ..report.phases };
                Opened::Recovered(report)
            }
            Opened::Created | Opened::Reopened => self,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::Mode;
    use super::built_of_rows;

    /// Verifies: [DESIGN] RULES.md D1584 (MC/DC of `built_of_rows`). A run
    /// cut is built of its rows to serve and kept to follow, a run ended is
    /// kept, and with no run an index a replayed definition made is built
    /// and one reopened is kept.
    #[test]
    fn an_index_is_built_of_its_rows_when_its_whole_run_was_cut() {
        assert!(built_of_rows(Some(false), false, Mode::Serve), "cut, to serve");
        assert!(!built_of_rows(Some(false), false, Mode::Follow), "cut, to follow");
        assert!(!built_of_rows(Some(true), true, Mode::Serve), "ended");
        assert!(built_of_rows(None, true, Mode::Serve), "no run, replayed");
        assert!(!built_of_rows(None, false, Mode::Serve), "no run, reopened");
    }
}

#[cfg(feature = "test-hooks")]
std::thread_local! {
    /// The highest commit timestamp the last open from an image on this
    /// thread found its files hold or its recovery wrote (RULES.md D1607).
    static OPENED_STAMPED: std::cell::Cell<Option<Timestamp>> = const { std::cell::Cell::new(None) };
}

/// \[DESIGN\] (RULES.md D1607) The highest commit timestamp a version may
/// carry that the last open of a database from its image on this thread
/// found its files hold or its recovery wrote, the first commit timestamp
/// of its undo store's life less one, for a test. None if no database
/// opened so since it was last asked.
#[cfg(feature = "test-hooks")]
pub fn opened_stamped() -> Option<Timestamp> {
    OPENED_STAMPED.with(std::cell::Cell::take)
}

#[cfg(feature = "test-hooks")]
impl Database {
    /// \[DESIGN\] The latest commit timestamp its clock has given or moved
    /// past, for a test (RULES.md D1607).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if the database is closed.
    pub fn latest_commit_timestamp(&self) -> Result<Timestamp> {
        Ok(self.snapshot()?.tx.stamped())
    }
}
