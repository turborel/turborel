//! \[DESIGN\] The export of a database (RULES.md D57). It holds the last
//! checkpoint's image, the manifest of the durable files, and the log's
//! records the checkpoint is recovered with.
//!
//! Every file in the directory must be of a kind the file manager knows
//! (`files/classes.rs`). A file of no kind known is refused, because an
//! export would leave its state behind. So is a database that holds a
//! table that keeps state outside its directory and log
//! (`TableStorage::kept_elsewhere`, `db/standby/elsewhere.rs`), which no
//! engine can give an export. The manifest lists the durable
//! files, each with its length and owner, as the last checkpoint left
//! them. It leaves out the log's and the catalog's files, which their own
//! stores carry, and the mark of running, which the image recorded not
//! clean carries (RULES.md D1164). It leaves out too what is the node's
//! own and never the database's state (`NODE_FILES`, RULES.md D3510), as
//! the node's certificates and key, so no backup or member installing
//! the export takes them. The export holds the checkpoints' turn
//! for its life (`Database::export`), so no checkpoint changes the data
//! file meanwhile. The turn is held shared, so several replicas fetch at
//! once.
//!
//! The records recovery reads go with the export as one more file
//! (`RECORDS_FILE`). They run from the first record of the oldest
//! transaction open at the checkpoint, or the oldest change a table's
//! pages lack, through the checkpoint's position. A replica installing the
//! export puts them in its own log first, so it recovers as this database
//! would. Without them the changes of transactions open at the checkpoint
//! could not be undone or redone. A replica installs an export by
//! `Standby::import` (`db/standby/import.rs`).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::files::{DatabaseFiles, LOCK};
use super::image::Image;
use super::stores::{MEMBER_FILE, MEMBER_STAGED};
use super::{Database, api};
use crate::bytes::{Put, Reader};
use crate::disk::io::{DiskFile, OpenMode, walk};
use crate::error::{Code, Result, SqlError};
use crate::files::{FileClass, FileKind, FileOwner};
use crate::log::Lsn;
use crate::threads::Hold;
use crate::txn::Persistence;

/// \[DESIGN\] The file of an export carrying the log's records its
/// checkpoint is recovered with, within the database's directory. It is
/// of the log's kind, so a replica installing the export writes it into
/// its log and not among its files.
pub const RECORDS_FILE: &str = "log/export.records";

/// \[DESIGN\] The directory, within a database's, of its node's own
/// certificates and key, which `turboreld tls init` writes (RULES.md
/// D3215, D3510).
pub const TLS_DIRECTORY: &str = "tls";
/// \[DESIGN\] The configuration file of a database a server serves
/// beside its default, in its directory (RULES.md D3510).
pub const OWN_CONFIG: &str = "turboreld.toml";
/// \[DESIGN\] The request of an owner recovery an offline command
/// stages in a member's directory (RULES.md D2910).
pub const OWNER_RECOVERY_REQUEST: &str = "owner-recovery";
/// \[DESIGN\] The outcome of the latest owner recovery staged on a
/// member, beside its request (RULES.md D3272).
pub const OUTCOME_FILE: &str = "owner-recovery-outcome";
/// \[DESIGN\] The request to start a member as a new group of one
/// (RULES.md D2914).
pub const ALONE_REQUEST: &str = "alone";
/// \[DESIGN\] The mark a member's node leaves as it stops cleanly, its
/// journal durable through all its database served, and takes as it next
/// starts (RULES.md D4144).
pub const CLOSED_MARK: &str = "replica-closed";

/// \[DESIGN\] What a database's directory holds of its node's own, never
/// of the database's state, by the first part of its path within the
/// directory (RULES.md D3510). Each names the node, holds its secrets or
/// asks it to do something as it starts, so an export leaves it behind,
/// and neither a backup nor a member installing the export takes it.
/// They are the lock, the member file and its staged write (RULES.md
/// D2932, D3670), the node's certificates and key, a database's own
/// configuration file, the requests an offline command stages on a
/// member and their outcome, and the mark of a clean stop. The member file says what its own directory
/// holds, so a restore writes its own and a member installing the export
/// keeps its own.
pub const NODE_FILES: [&str; 9] =
    [LOCK, MEMBER_FILE, TLS_DIRECTORY, OWN_CONFIG, OWNER_RECOVERY_REQUEST, OUTCOME_FILE, ALONE_REQUEST, MEMBER_STAGED, CLOSED_MARK];

/// Whether `within`, a path within a database's directory, is of its
/// node's own (`NODE_FILES`).
fn node_own(within: &Path) -> bool {
    within.components().next().is_some_and(|first| NODE_FILES.iter().any(|own| first.as_os_str() == *own))
}

/// The records of an export's file `RECORDS_FILE` encoded. The position
/// before the first comes first, then each record's position and bytes.
///
/// # Errors
///
/// SQLCODE -900 if there are more records, or a record holds more bytes,
/// than a stored count holds. They are checked before any is encoded.
fn encode_records(holds: Lsn, records: &[(Lsn, Vec<u8>)]) -> Result<Vec<u8>> {
    crate::bytes::fits(records.len(), "an export's log records")?;
    records.iter().try_for_each(|(_, record)| crate::bytes::fits(record.len(), "an export's log record"))?;
    let mut out = Vec::new();
    out.put_u64(holds.0);
    out.put_u32(crate::bytes::count_of(records.len()));
    for (at, record) in records {
        out.put_u64(at.0);
        out.put_bytes(record);
    }
    Ok(out)
}

/// \[DESIGN\] The records of an export's file `RECORDS_FILE`, as
/// `Database::export` wrote it. It gives the position before the first,
/// and the records from it on, in order (RULES.md D57).
///
/// # Errors
///
/// SQLCODE -916 if the bytes are malformed, or the records are out of
/// order.
pub fn decode_records(bytes: &[u8]) -> Result<(Lsn, Vec<Vec<u8>>)> {
    let mut r = Reader::new(bytes, "an export's records");
    let holds = Lsn(r.u64()?);
    let count = r.u32()?;
    let mut records = Vec::new();
    for index in 0..u64::from(count) {
        let at = r.u64()?;
        if at != holds.0.saturating_add(index).saturating_add(1) {
            return Err(SqlError::new(Code::Corrupt, format!("[DESIGN] RULES.md D57: an export's record at {at} is out of order")));
        }
        records.push(r.bytes()?.to_vec());
    }
    r.finish()?;
    Ok((holds, records))
}

/// \[DESIGN\] The bytes of the head of `RECORDS_FILE`, the position
/// before the first record and the count of records, a `u64` and a `u32`.
const RECORDS_HEAD: usize = 12;

/// \[EXTENSION\] The last position the records `source` carries reach
/// (`RECORDS_FILE`), if it carries any. That is the position before the
/// first and as many after it as there are, where a replica installing it
/// holds the log through (RULES.md D3623). Only the file's head is read.
///
/// # Errors
///
/// SQLCODE -916 if the head is malformed; the source's errors reading.
pub fn records_through(source: &mut dyn StateSource) -> Result<Option<Lsn>> {
    let Some(index) = source.files().iter().position(|f| f.within == Path::new(RECORDS_FILE)) else { return Ok(None) };
    let mut head = [0_u8; RECORDS_HEAD];
    let mut at = 0_usize;
    while at < RECORDS_HEAD {
        let read = source.read(index, u64::try_from(at).unwrap_or(u64::MAX), head.get_mut(at..).unwrap_or_default())?;
        if read == 0 {
            break;
        }
        at = at.saturating_add(read);
    }
    let mut r = Reader::new(head.get(..at).unwrap_or_default(), "an export's records");
    let (holds, count) = (r.u64()?, r.u32()?);
    Ok(Some(Lsn(holds.saturating_add(u64::from(count)))))
}

/// \[EXTENSION\] Checks that every file `source` lists holds its length's
/// bytes where it is, no fewer and no more, so an install that replaces a
/// database's state never begins from a staged file cut short, removed or
/// replaced by another fetch (RULES.md D3622). Its last byte is read, and
/// nothing is found past its length.
///
/// # Errors
///
/// SQLCODE -910 if a file is not whole; the source's errors reading, as
/// -915 of a file not there.
pub fn check_whole(source: &mut dyn StateSource) -> Result<()> {
    let mut byte = [0_u8; 1];
    for index in 0..source.files().len() {
        let (within, length) = source.files().get(index).map(|f| (f.within.clone(), f.length)).unwrap_or_default();
        let last = match length.checked_sub(1) {
            Some(at) => source.read(index, at, &mut byte)?,
            None => 1,
        };
        let past = source.read(index, length, &mut byte)?;
        if last != 1 || past != 0 {
            return Err(api(format!(
                "[EXTENSION] RULES.md D3622: the export's file {} does not hold its {length} bytes, so it is not installed",
                within.display()
            )));
        }
    }
    Ok(())
}

/// \[DESIGN\] A durable file of a database, as its manifest lists it
/// (RULES.md D57).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportedFile {
    /// Where it is.
    pub path: PathBuf,
    /// Where it is within the database's directory, and so where a replica
    /// installing the export puts it.
    pub within: PathBuf,
    /// Its length in bytes.
    pub length: u64,
    /// Whose it is.
    pub owner: FileOwner,
}

/// \[DESIGN\] An export of a database (RULES.md D57). It holds the last
/// checkpoint's image and the durable files of its manifest, read as they
/// were when the export began. Replication moves it to another replica
/// without decoding it (a `StateTransfer` of crate `turborel-replication`).
/// The core makes one and installs one.
///
/// Its contract is this. `image` and `files` do not change for the life of
/// the source. `read` of file `file` at offset `at` fills `into` from the
/// file as the export began. It returns how many bytes it filled, fewer
/// only at the file's end, so a source read twice gives the same bytes.
pub trait StateSource: Send {
    /// The checkpoint's image, an opaque catalog record.
    fn image(&self) -> &[u8];
    /// The durable files, as the manifest lists them.
    fn files(&self) -> &[ExportedFile];
    /// Reads file `file` (an index into `files`) at offset `at` into `into`.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if there is no file `file`; -915 if it cannot be read.
    fn read(&mut self, file: usize, at: u64, into: &mut [u8]) -> Result<usize>;
}

impl Database {
    /// \[DESIGN\] The durable files of this database, kept in a directory,
    /// as its last checkpoint left them, but its log's and its catalog's,
    /// by path. The module's documentation says which.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if it was not opened from files, or a file in its
    /// directory is of no kind the file manager knows; -915 if a file or
    /// directory cannot be read.
    pub fn export_manifest(&self) -> Result<Vec<ExportedFile>> {
        let files = self.exported_files()?;
        let hold = files.checkpointer.taking.hold("an export")?;
        let listed = manifest(&files);
        files.checkpointer.taking.leave(hold);
        listed
    }

    /// \[DESIGN\] An export of this database (RULES.md D57). It holds the
    /// last checkpoint's image and its manifest's files, read as they are
    /// now. The checkpoints' turn, held for the export's life, keeps them
    /// so. The log's records the checkpoint is recovered with come as one
    /// more file (`RECORDS_FILE`).
    ///
    /// # Errors
    ///
    /// As `export_manifest`; SQLCODE -910 if no checkpoint was recorded;
    /// -900, SQLSTATE TBR02, if a table keeps state outside its directory
    /// and log (`TableStorage::kept_elsewhere`).
    pub fn export(&self) -> Result<Box<dyn StateSource>> {
        self.snapshot()?.refuse_kept_elsewhere("exported")?;
        let files = self.exported_files()?;
        let hold = files.checkpointer.taking.hold("an export")?;
        // The export holds the turn from here on and leaves it as it is
        // dropped. So it is made with nothing yet, in case the rest fails.
        let mut export = Export {
            files: Arc::clone(&files),
            hold: Some(hold),
            image: Vec::new(),
            listed: Vec::new(),
            open: Vec::new(),
            records: Vec::new(),
        };
        export.listed = manifest(&files)?;
        let last = files
            .catalog
            .last()
            .ok_or_else(|| api("[DESIGN] RULES.md D57: a database exports its last checkpoint, and none was recorded"))?;
        // A copy of a running database has no clean close to reopen from
        // unrecovered, whether or not it is marked running (RULES.md D1164).
        let image = Image::decode(&last, &self.snapshot()?.types)?;
        export.image = Image { clean: false, ..image }.encode()?;
        export.records = self.recovery_records(&export.image)?;
        let length =
            u64::try_from(export.records.len()).map_err(|_| api("[DESIGN] an export's log records are longer than a file length holds"))?;
        export.listed.push(ExportedFile { path: PathBuf::new(), within: PathBuf::from(RECORDS_FILE), length, owner: FileOwner::Database });
        export.open = export.listed.iter().map(|_| None).collect();
        Ok(Box::new(export))
    }

    /// The files of this database, which only a database opened from its
    /// files exports.
    pub(super) fn exported_files(&self) -> Result<Arc<DatabaseFiles>> {
        self.files()?.ok_or_else(|| api("[DESIGN] RULES.md D57: only a database opened from its files exports them"))
    }

    /// The log's records recovery from the checkpoint `image` records
    /// reads, encoded for `RECORDS_FILE`. They run from the first of the
    /// oldest transaction open at it, or the oldest change a logged table's
    /// pages lack, whichever is first, through the checkpoint's position.
    /// That is as `db/files.rs` reads them to recover.
    fn recovery_records(&self, image: &[u8]) -> Result<Vec<u8>> {
        let (image, from) = self.recovery_from(image)?;
        let log = self.snapshot()?.log.clone().ok_or_else(|| api("[DESIGN] a database opened from its files has a log"))?;
        let mut records = Vec::new();
        for read in log.read_from(from) {
            let (at, bytes) = read?;
            if at >= image.through {
                break;
            }
            records.push((at, bytes));
        }
        encode_records(Lsn(from.0.saturating_sub(1)), &records)
    }
}

impl Database {
    /// The checkpoint `image` encodes, and the first record recovery from
    /// it reads. That is the first of the oldest transaction open at it, or
    /// the oldest change a logged table's pages lack, whichever is first. A
    /// backup carries the records from there (RULES.md D160).
    ///
    /// # Errors
    ///
    /// SQLCODE -916 if the image is malformed.
    pub(super) fn recovery_from(&self, image: &[u8]) -> Result<(Image, Lsn)> {
        let snapshot = self.snapshot()?;
        let image = Image::decode(image, &snapshot.types)?;
        let logged = snapshot.storage.values().filter(|s| s.capabilities().persistence == Persistence::Logged);
        let from = logged.map(|s| s.durable_through()).fold(image.start, Ord::min);
        Ok((image, from))
    }
}

/// The manifest of `files`' directory. The caller holds the checkpoints'
/// turn.
fn manifest(files: &DatabaseFiles) -> Result<Vec<ExportedFile>> {
    let (fs, dir) = (&*files.dir.0, files.dir.1.as_path());
    let mut listed = Vec::new();
    for path in walk(fs, dir)? {
        let within = path.strip_prefix(dir).unwrap_or(&path);
        // The node's own files are not the state (RULES.md D2932, D3510).
        if node_own(within) {
            continue;
        }
        let kind = FileKind::of(within);
        let Some(class) = kind.class() else {
            return Err(api(format!(
                "[DESIGN] RULES.md D57: {} is of no kind of file the database knows, so an export would leave it behind",
                path.display()
            )));
        };
        // The log's records and the catalog's image carry these. The image
        // recorded not clean carries the mark of running. The mark of a
        // directory made again is this directory's alone (RULES.md D3620).
        let carried = matches!(kind, FileKind::Log | FileKind::Catalog | FileKind::Opened | FileKind::Remade);
        if class == FileClass::Durable && !carried {
            let length = fs.open(&path, OpenMode::ReadOnly)?.size()?;
            listed.push(ExportedFile { length, owner: kind.owner(within), within: within.to_path_buf(), path });
        }
    }
    Ok(listed)
}

/// An export of a database, as the module's documentation describes.
struct Export {
    files: Arc<DatabaseFiles>,
    /// Its hold of the checkpoints' turn, until it is dropped.
    hold: Option<Hold>,
    image: Vec<u8>,
    /// The files, the records' file last.
    listed: Vec<ExportedFile>,
    /// Each file, once opened for reading.
    open: Vec<Option<Box<dyn DiskFile>>>,
    /// The records file's bytes (`RECORDS_FILE`).
    records: Vec<u8>,
}

impl StateSource for Export {
    fn image(&self) -> &[u8] {
        &self.image
    }

    fn files(&self) -> &[ExportedFile] {
        &self.listed
    }

    fn read(&mut self, file: usize, at: u64, into: &mut [u8]) -> Result<usize> {
        if file >= self.listed.len() {
            return Err(no_file(file));
        }
        if file.saturating_add(1) == self.listed.len() {
            let from = usize::try_from(at).unwrap_or(usize::MAX).min(self.records.len());
            let piece = self.records.get(from..).unwrap_or_default();
            let count = piece.len().min(into.len());
            into.get_mut(..count).unwrap_or_default().copy_from_slice(piece.get(..count).unwrap_or_default());
            return Ok(count);
        }
        let slot = self.open.get_mut(file).ok_or_else(|| no_file(file))?;
        if slot.is_none() {
            let path = self.listed.get(file).map(|f| &f.path).ok_or_else(|| no_file(file))?;
            *slot = Some(self.files.dir.0.open(path, OpenMode::ReadOnly)?);
        }
        slot.as_ref().map_or(Ok(0), |opened| opened.read_at(into, at))
    }
}

/// The error of a file `file` the export does not list.
fn no_file(file: usize) -> SqlError {
    SqlError::new(Code::Api, format!("[DESIGN] RULES.md D57: the export has no file {file}"))
}

impl Drop for Export {
    /// The checkpoints go on, once every export is dropped.
    fn drop(&mut self) {
        if let Some(hold) = self.hold.take() {
            self.files.checkpointer.taking.leave(hold);
        }
    }
}
