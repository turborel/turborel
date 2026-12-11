//! \[DESIGN\] The built-in catalog store (`db/stores.rs`, RULES.md D25).
//! It is a block file (`disk/block.rs`) of catalog records in the
//! database's directory, each appended and synced. The last whole one says
//! what state the database's files are in. A record cut short by a crash
//! is cut off when the file is opened, so the one before it stands. A
//! record damaged, with valid ones after it, refuses the file (SQLCODE
//! -916, `disk/block/tail.rs`).
//!
//! The file is `catalog.0` or `catalog.1`. Once one holds
//! CATALOG.COMPACT_AFTER_IMAGES records, or an append to it failed, the
//! next record is written alone to the other, made anew. A block file whose
//! append failed takes no more. The new file is synced with its directory
//! before the first is removed. So the catalog never grows past that, and
//! has no rename to rely on. Each record has a sequence number. Opening
//! takes the file whose last record's is higher, so a crash during the
//! switch leaves either the old file or the new one standing, and removes
//! the other.
//!
//! A sync that failed may leave a record in the system's cache alone,
//! read whole though no later sync writes it (RULES.md D4320). So opening
//! writes the last record again and syncs it before anything relies on it.
//!
//! A crash may also leave the new file half made, empty or shorter than a
//! block file's header, or a header never synced (RULES.md D3630). The new
//! file's header is synced before any record goes into it, so such a file
//! holds none, and the old file still holds every record. Opening removes
//! it beside a block file. Alone, it is refused, as any file that is not a
//! block file is, since nothing shows it the remains of a switch, unless
//! the directory shows its database was never made whole (`never_made`).
//!
//! ```text
//! record:     sequence u64, then the record given (`db/image.rs`)
//! ```

use std::mem;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use super::files::DATA;
use super::formats::FileFormats;
use super::stores::{CatalogStorage, CatalogStore, StorePlace};
use crate::bytes::{Put, Reader};
use crate::disk::block::{BlockFile, BlockId, BlockOptions, half_made};
use crate::disk::encoding::Pipeline;
use crate::disk::io::{Durability, FileSystem};
use crate::error::{Code, Result, SqlError};
use crate::files::REMADE;
use crate::hash::HashFunction;
use crate::sync::lock_builtin;

/// \[EXTENSION\] The built-in kind of catalog store. It is two files of the
/// database's directory, used by turns.
#[derive(Debug, Clone, Copy, Default)]
pub struct CatalogFiles;

impl CatalogStorage for CatalogFiles {
    fn name(&self) -> &'static str {
        "files"
    }

    fn open(&self, place: &StorePlace<'_>) -> Result<Option<Box<dyn CatalogStore>>> {
        let there = place.fs.exists(&place.dir.join(name(0)))? || place.fs.exists(&place.dir.join(name(1)))?;
        if !there {
            return Ok(None);
        }
        let opened = CatalogFile::open(Arc::clone(place.fs), place.dir.to_path_buf(), place.formats)?;
        Ok(opened.map(|catalog| -> Box<dyn CatalogStore> { Box::new(catalog) }))
    }

    fn create(&self, place: &StorePlace<'_>) -> Result<Box<dyn CatalogStore>> {
        let formats = (Arc::clone(&place.formats.hash), place.formats.pipeline.clone());
        Ok(Box::new(CatalogFile::create(Arc::clone(place.fs), place.dir.to_path_buf(), formats)?))
    }
}

/// A record and its sequence number, as the file holds it.
fn framed(sequence: u64, record: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(record.len().saturating_add(8));
    out.put_u64(sequence);
    out.extend_from_slice(record);
    out
}

/// A record with its sequence number.
type Numbered = (u64, Vec<u8>);

/// The sequence number and the record of what `framed` made.
fn unframed(bytes: &[u8]) -> Result<Numbered> {
    let mut r = Reader::new(bytes, "catalog record");
    let sequence = r.u64()?;
    Ok((sequence, r.rest().to_vec()))
}

/// The name of catalog file `which` (0 or 1). A catalog alternates between
/// the two.
fn name(which: usize) -> &'static str {
    if which == 0 { "catalog.0" } else { "catalog.1" }
}

/// \[DESIGN\] The default of CATALOG.COMPACT_AFTER_IMAGES. It is the records
/// a catalog file holds before the next goes to a new one.
pub const COMPACT_AFTER: usize = 64;

/// The file a catalog writes to now.
struct Active {
    blocks: BlockFile,
    /// Which of the two files it is (`name`).
    which: usize,
    records: usize,
    /// Set once an append failed. A block file then takes no more, so the
    /// next record goes to the other file.
    broken: bool,
}

/// \[DESIGN\] A database's catalog file.
struct CatalogFile {
    fs: Arc<dyn FileSystem>,
    dir: PathBuf,
    /// What its next file is checksummed with, and encoded through. It is as
    /// the one before it was, or as `set_formats` said.
    formats: Mutex<(Arc<dyn HashFunction>, Pipeline)>,
    /// Whether the next record goes to a new file, as the formats changed.
    switch: AtomicBool,
    /// The file it writes to. It is taken out while a record is written, so
    /// no lock is held over the file system's calls (RULES.md R-ERR-4).
    active: Mutex<Option<Active>>,
    /// Its last record, with its sequence number, kept apart from the file
    /// so it is read while one is written.
    last: Mutex<Option<Numbered>>,
}

/// The last record of `blocks`, with its sequence number, how many
/// records it holds, and where the last begins.
fn last_record(blocks: &BlockFile) -> Result<(Option<Numbered>, usize, Option<BlockId>)> {
    let mut cursor = blocks.cursor(blocks.first());
    let (mut payload, mut last, mut records, mut at) = (Vec::new(), None, 0_usize, None);
    while let Some(id) = cursor.next(&mut payload)? {
        records = records.saturating_add(1);
        last = Some(mem::take(&mut payload));
        at = Some(id);
    }
    Ok((last.as_deref().map(unframed).transpose()?, records, at))
}

impl CatalogFile {
    /// Creates a catalog in `dir`, checksummed with `hash` and encoded
    /// through `pipeline`.
    ///
    /// # Errors
    ///
    /// As the block file fails, SQLCODE -915 if it exists or cannot be
    /// written.
    fn create(fs: Arc<dyn FileSystem>, dir: PathBuf, (hash, pipeline): (Arc<dyn HashFunction>, Pipeline)) -> Result<CatalogFile> {
        let blocks = BlockFile::create(&*fs, &dir.join(name(0)), Arc::clone(&hash), pipeline.clone(), BlockOptions::default())?;
        let active = Active { blocks, which: 0, records: 0, broken: false };
        let formats = Mutex::new((hash, pipeline));
        Ok(CatalogFile { fs, dir, formats, switch: AtomicBool::new(false), active: Mutex::new(Some(active)), last: Mutex::new(None) })
    }

    /// Opens the catalog in `dir`. Of its two files it takes the one whose
    /// last record is the later, and removes the other. Records a crash cut
    /// short are cut off. Each file is read with the hash function and
    /// encodings it names, of `formats`'. A file a switch left half made
    /// (`half_made`) is removed too, if the other is a block file (RULES.md
    /// D3630). One half made alone, of a database never made whole
    /// (`never_made`), is removed, and then there is no catalog.
    ///
    /// # Errors
    ///
    /// As the block file fails. SQLCODE -916 if one is not a block file, and
    /// not one half made as above, or holds a malformed record, -915 if one
    /// cannot be read or removed.
    fn open(fs: Arc<dyn FileSystem>, dir: PathBuf, formats: &FileFormats) -> Result<Option<CatalogFile>> {
        let (mut found, mut half) = (Vec::new(), None);
        for which in 0..2 {
            let path = dir.join(name(which));
            if !fs.exists(&path)? {
                continue;
            }
            match BlockFile::open(&*fs, &path, &formats.hashes, &formats.encodings, BlockOptions::default()) {
                Ok((blocks, _)) => {
                    let (last, records, at) = last_record(&blocks)?;
                    found.push((Active { blocks, which, records, broken: false }, last, at));
                }
                // [DESIGN] RULES.md D3630. The record it was made for still
                // stands in the other file.
                Err(e) => {
                    if !half_made(&*fs, &path, &e)? {
                        return Err(e);
                    }
                    half = Some((which, e));
                }
            }
        }
        let newest =
            found.iter().enumerate().max_by_key(|(_, (_, last, _))| last.as_ref().map(|(sequence, _)| *sequence)).map(|(at, _)| at);
        let active = newest.and_then(|at| (at < found.len()).then(|| found.swap_remove(at)));
        let Some((active, last, at)) = active else {
            let Some((which, error)) = half else {
                return Err(SqlError::new(Code::Api, format!("[DESIGN] {} holds no catalog", dir.display())));
            };
            // A file half made alone is no catalog to take, nor proof that
            // none was ever written, so it is refused as it stands, unless
            // its directory is that proof.
            if !never_made(&*fs, &dir)? {
                return Err(error);
            }
            fs.remove(&dir.join(name(which)))?;
            fs.sync_dir(&dir)?;
            return Ok(None);
        };
        // [DESIGN] RULES.md D4320. Its last record may be one whose sync
        // failed, read whole from the system's cache though no later sync
        // writes it. It is written again and synced before anything relies
        // on it, the other file among them. Each record before it was synced
        // before the next was appended, as an append that failed sends the
        // next record to a new file and an opening writes its last again.
        if let Some(at) = at {
            active.blocks.rewrite_from(at, Durability::Full)?;
        }
        let mut removed = half.map(|(which, _)| which).into_iter().collect::<Vec<_>>();
        for (other, _, _) in found {
            drop(other.blocks);
            removed.push(other.which);
        }
        for which in &removed {
            fs.remove(&dir.join(name(*which)))?;
        }
        if !removed.is_empty() {
            fs.sync_dir(&dir)?;
        }
        let own = Mutex::new((Arc::clone(active.blocks.hash()), active.blocks.pipeline().clone()));
        let switch = AtomicBool::new(false);
        Ok(Some(CatalogFile { fs, dir, formats: own, switch, active: Mutex::new(Some(active)), last: Mutex::new(last) }))
    }
}

/// \[DESIGN\] RULES.md D4318. Whether `dir` shows no catalog of it was ever
/// whole. A database's data file is made once its catalog file is, so a
/// directory without one was left as its database was made. One marked made
/// again gave its database's files up, and its catalog is made after them.
fn never_made(fs: &dyn FileSystem, dir: &Path) -> Result<bool> {
    Ok(!fs.exists(&dir.join(DATA))? || fs.exists(&dir.join(REMADE))?)
}

impl CatalogStore for CatalogFile {
    /// Its file, until the next record goes to a new one.
    fn formats_behind(&self) -> u64 {
        u64::from(self.switch.load(Ordering::Acquire))
    }

    /// The next record goes to a new file in them.
    fn set_formats(&self, hash: Arc<dyn HashFunction>, pipeline: Pipeline) {
        let mut formats = lock_builtin(&self.formats);
        if formats.0.key_name() != hash.key_name() || formats.1.ids() != pipeline.ids() {
            self.switch.store(true, Ordering::Release);
        }
        *formats = (hash, pipeline);
    }

    fn last(&self) -> Option<Vec<u8>> {
        lock_builtin(&self.last).as_ref().map(|(_, record)| record.clone())
    }

    /// Records `record`, durably, with the next sequence number. It goes to
    /// a new file once this one holds `compact_after` records. Its file is
    /// taken out while it is written, so no lock is held over the file
    /// system, which may be a plug-in (RULES.md R-ERR-4). Records take turns
    /// already, as checkpoints do (`db/checkpoint.rs`). So one asked for
    /// meanwhile is refused, never waited for.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if another record is being written. Else as the file
    /// system or the block file fails.
    fn record(&self, record: &[u8], compact_after: usize) -> Result<()> {
        let taken = lock_builtin(&self.active).take();
        let mut active = taken
            .ok_or_else(|| SqlError::new(Code::Api, "[DESIGN] a catalog record is being written: records take turns (RULES.md R-ERR-4)"))?;
        let sequence = lock_builtin(&self.last).as_ref().map_or(0, |(s, _)| s.saturating_add(1));
        let written = self.write(&mut active, &framed(sequence, record), compact_after);
        *lock_builtin(&self.active) = Some(active);
        written?;
        *lock_builtin(&self.last) = Some((sequence, record.to_vec()));
        Ok(())
    }
}

impl CatalogFile {
    /// Writes `bytes`, a record framed, to `active`, durably. Once it holds
    /// `compact_after` records, an append to it failed, or its formats are
    /// to change, `bytes` goes alone to the other file, made anew, which
    /// `active` then is.
    fn write(&self, active: &mut Active, bytes: &[u8], compact_after: usize) -> Result<()> {
        if active.records < compact_after && !active.broken && !self.switch.load(Ordering::Acquire) {
            let appended = active.blocks.append(bytes).and_then(|_| active.blocks.sync(Durability::Full));
            if let Err(e) = appended {
                active.broken = true;
                return Err(e);
            }
            active.records = active.records.saturating_add(1);
            return Ok(());
        }
        // A switch of formats asked for is taken before the formats are
        // read, so one asked for meanwhile stays asked. It is asked again if
        // the new file is not made, so no record goes on in the old formats.
        let asked = self.switch.swap(false, Ordering::AcqRel);
        let made = self.compacted(active, bytes);
        if made.is_err() && asked {
            self.switch.store(true, Ordering::Release);
        }
        made
    }

    /// Writes `bytes` alone to the other file, made anew in the current
    /// formats, and removes `active`'s, which the new file then is.
    fn compacted(&self, active: &mut Active, bytes: &[u8]) -> Result<()> {
        let which = 1_usize.saturating_sub(active.which);
        let (path, old) = (self.dir.join(name(which)), self.dir.join(name(active.which)));
        if self.fs.exists(&path)? {
            self.fs.remove(&path)?;
        }
        let (hash, pipeline) = lock_builtin(&self.formats).clone();
        let blocks = BlockFile::create(&*self.fs, &path, hash, pipeline, BlockOptions::default())?;
        blocks.append(bytes)?;
        blocks.sync(Durability::Full)?;
        self.fs.sync_dir(&self.dir)?;
        self.fs.remove(&old)?;
        self.fs.sync_dir(&self.dir)?;
        *active = Active { blocks, which, records: 1, broken: false };
        Ok(())
    }
}

// Unit tests of records read back as written, the last whole one standing,
// and the file compacted into the other (RULES.md R-TEST-1, R-TEST-2).
#[cfg(test)]
mod tests;
