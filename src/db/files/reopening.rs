//! \[DESIGN\] What a database's state keeps of its directory as it is
//! opened (RULES.md D25, D56). It keeps its spill files' and plug-ins'
//! places, begins the log of older row versions anew, and reopens its
//! tables and indexes by their locators.

use std::path::Path;
use std::sync::Arc;

use super::Place;
use crate::catalog::{IndexDesc, TableDesc};
use crate::db::State;
use crate::disk::io::FileSystem;
use crate::engine::rows::SegmentPlace;
use crate::error::Result;
use crate::files::TRANSFER;
use crate::files::plugins::PLUGINS;
use crate::index::{Index, IndexMethod};
use crate::log::{FileLog, FileLogOptions, Log};
use crate::spill::{TempFiles, clear_dir};
use crate::storage::{StorageEngine, TableStorage};
use crate::value::DataType;

use super::{LOCK, TEMP, UNDO};

/// \[DESIGN\] Removes what a state transfer staged in `dir` of `fs`,
/// `transfer/`, under the directory's lock, as the database first opens
/// (RULES.md D3424). A process before staged it, and a fetch begins again
/// from nothing, so it is of no use, and it would only take room
/// STORAGE.MAX_BYTES counts, as the walk that follows would count it. It is
/// not removed as the database opens again in place, as a fetch of this
/// process may be staging there, and the lock is given back before the
/// opening takes it, through `fs`, not the file manager, whose fence would
/// take it given back for lost.
///
/// # Errors
///
/// SQLCODE -915 if another holds the lock, or an entry cannot be removed.
pub(super) fn clear_staged(fs: &Arc<dyn FileSystem>, dir: &Path) -> Result<()> {
    let staged = dir.join(TRANSFER);
    if !fs.exists(&staged)? {
        return Ok(());
    }
    let _held = fs.lock(&dir.join(LOCK))?;
    clear_dir(&**fs, &staged)
}

impl State {
    /// Keeps its spill areas' files in `dir` of `fs` from now on, every file
    /// a run before left there removed (RULES.md D3424).
    pub(super) fn keep_in(&self, fs: &Arc<dyn FileSystem>, dir: &Path) -> Result<()> {
        self.work.set_temp(TempFiles::new(Arc::clone(fs), &dir.join(TEMP)))
    }

    /// Keeps its plug-ins' own files at `place` from now on, in its
    /// `plugins/`, their shadowed directories recovered as its image left
    /// them (RULES.md D56, D4040).
    /// This runs once its files' formats are known, before its tables open.
    pub(super) fn keep_plugins_in(&self, place: &Place<'_>) -> Result<()> {
        self.plugins.set_place(Arc::clone(place.fs), place.path(PLUGINS), (Arc::clone(&place.layout.formats.hash), place.decided))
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
