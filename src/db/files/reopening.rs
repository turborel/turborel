//! \[DESIGN\] What a database's state keeps of its directory as it is
//! opened (RULES.md D25, D56). It keeps its spill files' and plug-ins'
//! places, begins the log of older row versions anew, and reopens its
//! tables and indexes by their locators, replaying what they lack.

use std::path::Path;
use std::sync::Arc;

use super::{Mode, Place, Reopening};
use crate::catalog::{IndexDesc, TableDesc};
use crate::db::image::Image;
use crate::db::recovery::{Definitions, Touched};
use crate::db::{Database, RecoveryReport, State};
use crate::disk::io::FileSystem;
use crate::engine::rows::{SegmentPlace, UndoStore};
use crate::error::Result;
use crate::files::plugins::PLUGINS;
use crate::index::{Index, IndexMethod};
use crate::log::record::Change;
use crate::log::{FileLog, FileLogOptions, Log, Lsn, sealed};
use crate::spill::TempFiles;
use crate::storage::{StorageEngine, TableStorage};
use crate::txn::{Persistence, Timestamp};
use crate::value::DataType;

use super::{TEMP, UNDO};

impl State {
    /// Keeps its spill areas' files in `dir` of `fs` from now on, the spill
    /// files a run before left removed.
    pub(super) fn keep_in(&self, fs: &Arc<dyn FileSystem>, dir: &Path) -> Result<()> {
        self.work.set_temp(TempFiles::new(Arc::clone(fs), &dir.join(TEMP)))
    }

    /// Keeps its plug-ins' own files at `place` from now on, in its
    /// `plugins/`, their shadowed directories recovered (RULES.md D56).
    /// This runs once its files' formats are known, before its tables open.
    pub(super) fn keep_plugins_in(&self, place: &Place<'_>) -> Result<()> {
        self.plugins.set_place(Arc::clone(place.fs), place.path(PLUGINS), Arc::clone(&place.layout.formats.hash))
    }

    /// The storage of the table `desc` in `engine`. It is reopened by its
    /// locator while the database is reopened and the engine can, else new.
    /// A new one is refused in a replicated database if it keeps state
    /// elsewhere (SQLCODE -900, RULES.md D57).
    pub(in crate::db) fn table_storage(&mut self, engine: &dyn StorageEngine, desc: &TableDesc) -> Result<Arc<dyn TableStorage>> {
        if let Some(reopening) = self.reopening.as_mut() {
            let found = reopening.tables.get(&(desc.name.clone(), desc.generation));
            let reopened = found.map(|locator| engine.open_table(desc, locator)).transpose()?.flatten();
            if let Some(storage) = reopened {
                return Ok(Arc::from(storage));
            }
            reopening.made.push(desc.name.clone());
        }
        let storage: Arc<dyn TableStorage> = Arc::from(engine.create_table(desc)?);
        self.refuse_made_elsewhere(desc, &*storage)?;
        Ok(storage)
    }

    /// Whether the database is being opened from its files, index `name`
    /// then left to be built once its tables are (`Database::reopen`).
    pub(in crate::db) fn leave_unbuilt(&mut self, name: &str) -> bool {
        let Some(reopening) = self.reopening.as_mut() else { return false };
        if !reopening.unbuilt.iter().any(|n| n == name) {
            reopening.unbuilt.push(name.to_owned());
        }
        reopening.replayed.push(name.to_owned());
        true
    }

    /// The structure of index `index` of `method` on columns of `types`,
    /// of table `table` as of its generation. It is reopened by its locator
    /// while the database is reopened and the method can, else new. With it
    /// comes whether it holds its entries. A new one does not, unless it is
    /// built once the database is reopened.
    pub(in crate::db) fn index_structure(
        &mut self,
        method: &dyn IndexMethod,
        (index, table): (&IndexDesc, &TableDesc),
        types: &[DataType],
    ) -> Result<(Arc<dyn Index>, bool)> {
        if let Some(reopening) = self.reopening.as_mut() {
            let found = reopening.indexes.get(&(index.name.clone(), table.generation));
            let reopened = found.map(|locator| method.open_on(types, locator, (table, index))).transpose()?.flatten();
            let imaged = found.is_some();
            if let Some(structure) = reopened {
                return Ok((Arc::from(structure), true));
            }
            reopening.unbuilt.push(index.name.clone());
            if !imaged {
                reopening.replayed.push(index.name.clone());
            }
            // Built once the database is reopened (`Database::reopen`).
            return Ok((Arc::from(method.create_on(types, (table, index))?), true));
        }
        // Its keys are in the clear, unless the files are encrypted.
        self.check_index_hidden(table)?;
        Ok((Arc::from(method.create_on(types, (table, index))?), false))
    }
}

impl Database {
    /// Makes the definitions of `image` again, reopening its tables and
    /// indexes; replays from `log` what the tables lack, if any lacks
    /// something, with a report of it, and mends the indexes reopened where
    /// it touched rows; builds the indexes not reopened. The life of its
    /// store of older row versions `undo` begins past every commit timestamp
    /// a version its files hold, or its recovery writes, may carry (RULES.md
    /// D1546, D1607).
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
        // Recovery writes the whole log. A following database's files hold
        // no change past where each table is durable (D1607).
        let newest = snapshot.storage.values().filter(logged).map(|s| s.durable_through()).max().unwrap_or(image.through);
        let stamped = self.stamped(image, log, if mode == Mode::Serve { log.end() } else { newest })?;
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
        self.change(|st| {
            let reopened = st.reopening.take().unwrap_or_default();
            // [DESIGN] RULES.md D1584. An index whose structure is logged
            // holds what its records gave it, a transaction's left open
            // too, so only a part of it taking the rows is mended
            // (`State::mended_part`). One a definition replayed made is not
            // built again, as the replay applied every record of its
            // structure after it, a run of its whole first. Its part taking
            // the rows, made empty with it, is filled.
            let linked: Vec<String> = st.indexes.iter().filter(|(_, i)| i.logs_structure()).map(|(n, _)| n.clone()).collect();
            let whole = |ix: &IndexDesc| linked.contains(&ix.name) && reopened.replayed.contains(&ix.name);
            let rebuilt = |ix: &IndexDesc| (reopened.unbuilt.contains(&ix.name) || reopened.made.contains(&ix.table)) && !whole(ix);
            // The clock goes first. Rebuilding reads versions, which are
            // seen through the timestamps they were stamped with.
            st.tx.advance_past(image.highest, image.wall);
            // A version stamped at or before what its files hold names no
            // older one of this life of the store, and one stamped later
            // does, whatever its ids (RULES.md D1546, D1607).
            undo.begin_life(stamped.saturating_add(1));
            st.tx.holds_stamped(stamped);
            st.mend_indexes(&mut touched, |ix| !rebuilt(ix) && !whole(ix))?;
            st.rebuild_indexes_where(rebuilt)?;
            st.fill_unlogged_parts(&reopened.replayed, &linked)?;
            Ok(())
        })?;
        Ok(report)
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

/// The log of older row versions at `place`, begun anew. The segments a
/// run before left are removed, as no reader of them is left.
///
/// # Errors
///
/// SQLCODE -915 if they cannot be removed, or the log made.
pub(super) fn undo_log(place: &Place<'_>) -> Result<Arc<dyn Log>> {
    let dir = place.path(UNDO);
    if place.fs.exists(&dir)? {
        for path in place.fs.read_dir(&dir)? {
            place.fs.remove(&path)?;
        }
    }
    let options = FileLogOptions { pipeline: place.layout.formats.pipeline.clone(), ..place.options.undo.clone() };
    let log = FileLog::create(Arc::clone(place.fs), &dir, Arc::clone(&place.layout.formats.hash), options)?;
    Ok(Arc::new(log.telling(Arc::clone(&place.events))))
}

/// The directory of the segments of loads' groups.
const GROUPS: &str = "groups";

/// \[DESIGN\] Where the database's loads write their groups (RULES.md
/// D1146). That is its `groups` directory, not shadowed.
///
/// # Errors
///
/// SQLCODE -915 if the directory cannot be made or read.
pub(super) fn segment_place(place: &Place<'_>) -> Result<Arc<SegmentPlace>> {
    let dir = place.path(GROUPS);
    Ok(Arc::new(SegmentPlace::new(Arc::clone(place.fs), dir, Arc::clone(&place.layout.formats.hash))?))
}
