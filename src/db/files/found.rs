//! \[DESIGN\] The catalog and the log a database's directory holds, found
//! as it opens, or made where it holds none (RULES.md D25). A directory
//! that holds a log and no catalog is refused, and so is one the database
//! opened before, now opened in place, unless it is marked made again
//! (RULES.md D3620, `files/remade.rs`). It is then made anew over its log,
//! which is kept.

use std::path::Path;
use std::sync::Arc;

use super::super::image::Image;
use super::super::snapshot::Snapshot;
use super::super::stores::{CatalogStore, OpenedLog, StorePlace};
use super::super::{Database, api};
use super::{Mode, Opened, Pagers, Place, remade};
use crate::disk::io::FileSystem;
use crate::error::Result;
use crate::log::{FileLogOptions, Log, Lsn};
use crate::value::Value;

impl Database {
    /// The log at `place`, of the database's log storage, and the bytes
    /// opening it cut, with `image`, the last recorded there. A database
    /// whose making was stopped before its first image was whole has its
    /// log made if it finds none, and its image as `create_files` would
    /// have recorded it, opened as `mode` (RULES.md D4318).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if it finds none, though the catalog there is of a
    /// database made whole, as the log is kept by another storage. The
    /// storage's errors.
    pub(super) fn log_at(&self, place: &Place<'_>, image: Option<Image>, mode: Mode) -> Result<(Option<Image>, OpenedLog)> {
        let logs = self.log_storage(&place.log_options())?;
        let at = place.store().through(image.as_ref().map_or(Lsn(0), |i| i.through));
        let unfinished = image.as_ref().is_none_or(Image::unfinished);
        let opened = match logs.open(&at)? {
            Some(opened) => opened,
            None if unfinished => OpenedLog { log: logs.create(&at)?, cut: 0 },
            None => {
                return Err(api(format!(
                    "[DESIGN] {} holds a catalog, but its log storage, {}, finds no log: open it with the storage that keeps its log (`Database::set_log_storage`)",
                    place.dir.display(),
                    logs.name()
                )));
            }
        };
        if !unfinished || opened.log.read_from(Lsn(0)).next().is_some() {
            return Ok((image, opened));
        }
        let first = mode.end(&*opened.log);
        Ok((image.map(|i| Image { through: first, start: first, ..i }), opened))
    }

    /// The catalog store at `place`, of the database's catalog storage, if
    /// it finds one. Whether a directory marked made again stays so is
    /// settled once the database is open (`settle_mark`, RULES.md D4201).
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if it finds none but a database's log is there, as the
    /// catalog is kept by another storage, or as its files were lost; or if
    /// it finds none where the database opened before, as it is opened in
    /// place. Neither is refused in a directory marked made again. The
    /// storage's errors.
    pub(super) fn catalog_at(&self, place: &StorePlace<'_>) -> Result<Option<Box<dyn CatalogStore>>> {
        let storage = self.catalog_storage()?;
        let found = storage.open(place)?;
        if found.is_some() {
            return Ok(found);
        }
        if remade::marked(&**place.fs, place.dir)? {
            return Ok(None);
        }
        // [EXTENSION] RULES.md D3620. Its log, a group's journal, may have
        // let go what only its files held, so it is never made anew there.
        if self.opening()?.is_some_and(|first| first.in_place(place.dir)) {
            return Err(api(format!(
                "[EXTENSION] RULES.md D3620: {} held this database, opened again in place, and its catalog storage, {}, finds no catalog \
                 there now: it is not made anew over the log it kept",
                place.dir.display(),
                storage.name()
            )));
        }
        let logs = self.log_storage(&FileLogOptions::default())?;
        // Only looked for, because opening it would recover it.
        if logs.exists(place)? {
            return Err(api(format!(
                "[DESIGN] {} holds a database's log, but its catalog storage, {}, finds no catalog: open it with the storage that keeps its catalog (`Database::set_catalog_storage`)",
                place.dir.display(),
                storage.name()
            )));
        }
        Ok(None)
    }

    /// New files for a database at `place`. Its first image records its
    /// settings, those fixed at its creation among them. In a directory
    /// marked made again the database takes the id its mark names, if it
    /// names one, and the mark stays or goes as the opening ends
    /// (`settle_mark`, RULES.md D4201).
    pub(super) fn create_files(&self, place: Place<'_>, given: &[(String, Value)], mode: Mode) -> Result<Opened> {
        let id = remade::named(&**place.fs, place.dir)?;
        let place = &place.remade(id);
        let catalog = self.catalog_storage()?.create(&place.store())?;
        self.attach_pager(place, Pagers::Create)?;
        place.shadows.commit()?;
        // [DESIGN] RULES.md D1641. Its id is recorded before its log is
        // made, so a log is never found with no image to name whose it is.
        let (snapshot, compact) = (Snapshot::of(&*self.snapshot()?)?, self.snapshot()?.compact_after());
        let named = Image { snapshot, database: place.database, ..Image::default() };
        catalog.record(&named.encode()?, compact)?;
        let log = self.made_log(place)?;
        catalog.record(&Image { through: mode.end(&*log), start: mode.end(&*log), ..named }.encode()?, compact)?;
        let first = mode.end(&*log);
        self.set_log(log)?;
        self.attach_files(place.files(catalog))?;
        self.opened(given, mode)?;
        self.follow_if(mode, (first, first), &crate::txn::Covered::default())?;
        Ok(Opened::Created)
    }

    /// \[DESIGN\] Settles the mark of `dir` of `fs`, made again, as an
    /// opening `mode` ends (RULES.md D4201). A database opened to follow
    /// there that holds no record of its group's log is one made anew, and
    /// awaits its group's state, whether made now or found as made before
    /// a restart. The mark stays, so a restart finds it so again, and the
    /// database is noted so, refusing logins (RULES.md D4200). Otherwise
    /// the mark goes, as a catalog is there.
    ///
    /// # Errors
    ///
    /// The file system's.
    pub(super) fn settle_mark(&self, fs: &dyn FileSystem, dir: &Path, mode: Mode) -> Result<()> {
        let anew = mode == Mode::Follow && remade::marked(fs, dir)?;
        let holds_none = anew && self.holds_through()? == Lsn(0);
        if !holds_none {
            remade::unmark(fs, dir)?;
        }
        self.note_made_anew(holds_none)
    }

    /// The log of a database made at `place`, new, but in a directory
    /// marked made again the log there, its replica's journal, opened and
    /// kept (RULES.md D3620).
    fn made_log(&self, place: &Place<'_>) -> Result<Arc<dyn Log>> {
        let logs = self.log_storage(&place.log_options())?;
        let kept = if remade::marked(&**place.fs, place.dir)? { logs.open(&place.store())? } else { None };
        match kept {
            Some(kept) => Ok(kept.log),
            None => logs.create(&place.store()),
        }
    }
}
