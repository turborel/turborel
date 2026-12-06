//! \[EXTENSION\] A replica's database installing an export of the
//! primary's (RULES.md D57, `Standby::import`). The database, deposed or
//! following, ends its service as it is opened again in place
//! (`standby/reopen.rs`). \[EXTENSION\] Nothing of its own goes before
//! every file the export lists is found whole and its image is read
//! (RULES.md D3622). Then its state files are removed
//! (`clear_state_files`), the directory marked made again first (RULES.md
//! D3620), the export's files are written where its manifest says and
//! synced, and the export's image is recorded in a new catalog file. The
//! journal in `log/` is its replica's, and is kept. Opened again to
//! follow, it recovers from the image alone, holds the log through the
//! record before the image's start, and the mark is taken out. A crash or
//! a failure meanwhile leaves the mark and no catalog, so the next opening
//! makes the database anew, holding no record, and its replica fetches
//! the state again. Nothing of it is read before the catalog is, and the
//! catalog is the last written. \[DESIGN\] A database awaiting its group's
//! state, its log lost, has none of its files open. Its files are removed
//! the same way, its id the one they hold, and it is opened in place from
//! then on (RULES.md D3806).

use std::path::Path;
use std::sync::atomic::Ordering;

use super::super::export::{StateSource, check_whole};
use super::super::files::{LOCK, Mode, mark_remade};
use super::super::image::Image;
use super::super::stores::StorePlace;
use super::super::{Database, api};
use crate::disk::block::DATABASE_ID_BYTES;
use crate::disk::io::{Durability, FileSystem, OpenMode, walk};
use crate::error::Result;
use crate::files::FileKind;
use crate::log::Lsn;
use crate::value::types::TypeRegistry;

/// \[DESIGN\] The bytes read from an export's file at a time.
const PIECE: usize = 1 << 20;

/// Removes the files of `dir` that hold the database's state, which the
/// export's replace. These are the data file and its side files, the
/// plug-ins', the catalog's, the loads' group segments and the mark of
/// running. The log's and the lock stay. \[EXTENSION\] The directory is
/// marked made again first (RULES.md D3620), so whatever stops it before
/// a catalog is written there again leaves one the next opening makes
/// anew, never one refused for good. The mark names the database `id`,
/// if it is known, which the database made anew takes.
///
/// # Errors
///
/// SQLCODE -915 if the mark cannot be written or a file removed.
pub(in crate::db) fn clear_state_files(fs: &dyn FileSystem, dir: &Path, id: Option<&[u8; DATABASE_ID_BYTES]>) -> Result<()> {
    mark_remade(fs, dir, id)?;
    for path in walk(fs, dir)? {
        let within = path.strip_prefix(dir).unwrap_or(&path);
        let kind = FileKind::of(within);
        // The mark of running is of the state replaced too, not the export's.
        let replaced =
            matches!(kind, FileKind::Data | FileKind::Shadow | FileKind::Plugin | FileKind::Catalog | FileKind::Opened | FileKind::Groups);
        if replaced && within != Path::new(LOCK) {
            fs.remove(&path)?;
        }
    }
    Ok(())
}

/// Writes the export `source`'s files into `dir` of `fs`, where its
/// manifest says, each synced.
fn write_files(fs: &dyn FileSystem, dir: &Path, source: &mut dyn StateSource) -> Result<()> {
    let mut piece = vec![0; PIECE];
    for (index, file) in source.files().to_vec().iter().enumerate() {
        // The records the export carries are the log's. The replica's
        // driver holds them in its log before the export is installed.
        if FileKind::of(&file.within) == FileKind::Log {
            continue;
        }
        let target = dir.join(&file.within);
        if let Some(parent) = target.parent() {
            fs.create_dir_all(parent)?;
        }
        let written = fs.open(&target, OpenMode::CreateNew)?;
        let mut at = 0_u64;
        while at < file.length {
            let read = source.read(index, at, &mut piece)?;
            if read == 0 {
                return Err(api(format!("[DESIGN] RULES.md D57: the export's file {} ends before its length", file.within.display())));
            }
            written.write_all_at(piece.get(..read).unwrap_or_default(), at)?;
            at = at.saturating_add(u64::try_from(read).unwrap_or(u64::MAX));
        }
        written.sync(Durability::Full)?;
    }
    Ok(())
}

/// \[DESIGN\] RULES.md D1641. The export's `image` as this database
/// records it, naming its `own` id, if it has one, not the exporter's. The
/// journal in `log/` is this replica's and is kept, and its segments name
/// this database, so the image does too. It is read either way, so an
/// image that cannot be is refused before anything is replaced (RULES.md
/// D3622).
///
/// # Errors
///
/// The image's decoding and encoding errors.
fn owned(image: &[u8], own: Option<[u8; DATABASE_ID_BYTES]>, types: &TypeRegistry) -> Result<Vec<u8>> {
    let read = Image::decode(image, types)?;
    let Some(own) = own else { return Ok(image.to_vec()) };
    Image { database: own, ..read }.encode()
}

impl Database {
    /// Installs `source`, as the module's documentation tells.
    pub(in crate::db) fn import_state(&self, mut source: Box<dyn StateSource>) -> Result<Lsn> {
        let opening = self.first_opening("takes an export")?;
        self.deposed_before("it takes an export")?;
        // [EXTENSION] RULES.md D3622. Whole and read before its own goes.
        check_whole(&mut *source)?;
        // Its own id, which its log's segments name, before its files go.
        // [DESIGN] RULES.md D3806. Awaiting the state, its log lost, none of
        // its files is open, and its id is the one they hold.
        let awaited = opening.awaited_database()?;
        let own = self.files()?.map(|files| files.database).or(awaited);
        let image = owned(source.image(), own, &opening.state.types)?;
        self.end_service(&opening, "it takes an export")?;
        let (fs, dir) = (&opening.fs, opening.dir.as_path());
        clear_state_files(&**fs, dir, own.as_ref())?;
        // Its directory's lock given up, so it is opened there.
        opening.end_awaiting()?;
        write_files(&**fs, dir, &mut *source)?;
        let formats = opening.state.layout(&opening.state.settings)?.formats;
        let catalog = self.catalog_storage()?.create(&StorePlace::new(fs, dir, &formats))?;
        catalog.record(&image, opening.state.compact_after())?;
        drop(catalog);
        fs.sync_dir(dir)?;
        self.open_managed(fs, dir, &opening.options, Mode::Follow)?;
        opening.opened.store(true, Ordering::Release);
        self.stay_retired()?;
        self.service_opened();
        self.holds_through()
    }
}
