//! A database reopened from its files, its tables and indexes as its
//! image left them, the log replayed where they lack something, and each
//! phase timed (RULES.md D25, D1497).

use std::sync::Arc;
use std::time::{Duration, Instant};

use super::{Mode, Opened, Reopening};
use crate::catalog::IndexDesc;
use crate::db::image::Image;
use crate::db::recovery::{Definitions, Touched};
use crate::db::{Database, OpenPhases, RecoveryReport};
use crate::engine::rows::UndoStore;
use crate::error::Result;
use crate::log::Log;
use crate::storage::TableStorage;
use crate::txn::Persistence;

impl Database {
    /// Makes the definitions of `image` again, reopening its tables and
    /// indexes; replays from `log` what the tables lack, if any lacks
    /// something, with a report of it, and mends the indexes reopened where
    /// it touched rows; builds the indexes not reopened. The life of its
    /// store of older row versions `undo` begins past every timestamp its
    /// files hold. The report holds how long the replay, the mending and
    /// the building took.
    pub(super) fn reopen(&self, image: &Image, log: &dyn Log, (mode, undo): (Mode, &UndoStore)) -> Result<Option<RecoveryReport>> {
        let reopening = Reopening {
            tables: image.tables.iter().map(|(name, generation, locator)| ((name.clone(), *generation), locator.clone())).collect(),
            indexes: image.indexes.iter().map(|(name, generation, locator)| ((name.clone(), *generation), locator.clone())).collect(),
            ..Reopening::default()
        };
        self.change(|st| {
            st.reopening = Some(reopening);
            st.install(&image.snapshot)
        })?;
        let snapshot = self.snapshot()?;
        let logged = |s: &&Arc<dyn TableStorage>| s.capabilities().persistence == Persistence::Logged;
        let oldest = snapshot.storage.values().filter(logged).map(|s| s.durable_through()).min().unwrap_or(image.through);
        let replaying = Instant::now();
        let (report, mut touched) = if image.clean && oldest >= log.end() {
            self.settle_closed_loads(mode)?;
            (None, Touched::default())
        } else {
            let from = oldest.min(image.start);
            let (report, touched) = match mode {
                Mode::Serve => self.replay(&mut log.read_from(from), Definitions::From(image.through))?,
                Mode::Follow => self.replay_to_image(log, from, image.through)?,
            };
            (Some(report), touched)
        };
        let replay = replaying.elapsed();
        let mut mended = report.unwrap_or_default();
        let (mend, rebuild, methods) = self.change(|st| {
            let reopened = st.reopening.take().unwrap_or_default();
            // The clock goes first. Rebuilding reads versions, which are
            // seen through the timestamps they were stamped with.
            st.tx.advance_past(image.highest, image.wall);
            // A version stamped before now names no older one of this
            // life of the store (RULES.md D1546).
            undo.begin_life(st.tx.latest_commit().saturating_add(1));
            let mending = Instant::now();
            let methods = st.mend_indexes(&mut touched, |ix| !reopened.rebuilds(ix), &mut mended)?;
            let building = Instant::now();
            st.rebuild_indexes_where(|ix| reopened.rebuilds(ix))?;
            Ok((building.duration_since(mending), building.elapsed(), methods))
        })?;
        self.mended_now(methods);
        Ok(report.map(|_| RecoveryReport { phases: OpenPhases { replay, mend, rebuild, ..mended.phases }, ..mended }))
    }
}

impl Reopening {
    /// Whether index `ix` is built anew as the database opens, not mended.
    /// It is if it could not be reopened, or its table was made again by a
    /// definition replayed.
    pub(in crate::db) fn rebuilds(&self, ix: &IndexDesc) -> bool {
        self.unbuilt.contains(&ix.name) || self.made.contains(&ix.table)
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
