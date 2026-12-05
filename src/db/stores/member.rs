//! \[EXTENSION\] The member file, the record in a database's directory of
//! what the directory is (RULES.md D3670). A directory holds a database
//! kept by no group, whose `log/` is its own log, or a member of a replica
//! group, whose `log/` is its replica's journal. Nothing else stored tells
//! the two apart for certain, so the member file says which, in one line
//! of text. It reads `standalone` for a database kept alone, `member` for
//! a member its node's settings name, or `number=host:port` for a member
//! a database kept alone was made in place, which its node takes though
//! its settings name none (RULES.md D2932).
//!
//! The file is written as the directory is first made, before any of the
//! database's files, by the first opening (`open_files` alone,
//! `open_following` as a member), a restore and a seed, and rewritten by a
//! database made a group in place (`Database::regroup`). Each write
//! goes to a staged file, synced, which then takes the file's place and
//! has its directory synced, so a crash leaves the record before or the
//! record after and never part of one. A staged file left by a crash is
//! removed as the directory is next opened.
//!
//! Each first opening checks the record. A member's opening over a
//! directory that records a database kept alone is refused, and so is the
//! opening alone of a directory that records a member, each before
//! anything there is read or changed. A directory holding a database but
//! no record was made before the record was kept. It is opened as it is
//! asked to be, and its record is written once it has opened, so later
//! openings are certain. A member started over such a directory still
//! meets the journal's own check (RULES.md D3511).

use std::path::Path;
use std::sync::Mutex;

use super::super::files::Mode;
use super::super::{Database, api};
use super::MEMBER_FILE;
use crate::disk::io::{Durability, FileSystem, OpenMode};
use crate::error::{Code, Result, SqlError};
use crate::sync::lock;

/// \[EXTENSION\] The member file's word for a directory holding a database
/// kept by no group (RULES.md D3670).
pub const STANDALONE: &str = "standalone";

/// \[EXTENSION\] The member file's word for a directory holding a member of
/// a replica group whose node's settings name it (RULES.md D3670).
pub const MEMBER: &str = "member";

/// \[EXTENSION\] Where the member file is written before it takes the
/// file's place (RULES.md D3670). It is the node's own, as the member file
/// is, so no export carries it.
pub(in crate::db) const MEMBER_STAGED: &str = "member.staged";

/// \[EXTENSION\] What a database's directory holds, as its member file
/// records it (RULES.md D3670).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectoryKind {
    /// A database kept by no group.
    Standalone,
    /// A member of a replica group.
    Member,
}

impl DirectoryKind {
    /// The kind a first opening of `mode` expects, a database kept alone
    /// to serve and a member to follow a group's log.
    pub(in crate::db) fn of(mode: Mode) -> DirectoryKind {
        match mode {
            Mode::Serve => DirectoryKind::Standalone,
            Mode::Follow => DirectoryKind::Member,
        }
    }

    /// Its word in the member file.
    fn word(self) -> &'static str {
        match self {
            DirectoryKind::Standalone => STANDALONE,
            DirectoryKind::Member => MEMBER,
        }
    }
}

/// The kind a first opening expects, kept until that opening takes it
/// with the directory locked (`Database::unrecorded`).
#[derive(Default)]
pub(in crate::db) struct Awaited(Mutex<Option<DirectoryKind>>);

/// \[EXTENSION\] Writes `text`, one line, as the member file of `dir` of
/// `fs`, durably, as the module's documentation tells (RULES.md D3670).
///
/// # Errors
///
/// SQLCODE -915 if a file cannot be written, synced or renamed; the
/// record before then stands.
pub fn record_member_file(fs: &dyn FileSystem, dir: &Path, text: &str) -> Result<()> {
    let staged = dir.join(MEMBER_STAGED);
    if fs.exists(&staged)? {
        fs.remove(&staged)?;
    }
    let file = fs.open(&staged, OpenMode::CreateNew)?;
    file.write_all_at(format!("{text}\n").as_bytes(), 0)?;
    file.sync(Durability::Full)?;
    drop(file);
    fs.rename(&staged, &dir.join(MEMBER_FILE))?;
    fs.sync_dir(dir)
}

/// \[EXTENSION\] The text of the member file of `dir` of `fs`, trimmed, if
/// it has one (RULES.md D3670).
///
/// # Errors
///
/// SQLCODE -915 if it cannot be read; -916 if it is not text.
pub fn member_file_text(fs: &dyn FileSystem, dir: &Path) -> Result<Option<String>> {
    let path = dir.join(MEMBER_FILE);
    if !fs.exists(&path)? {
        return Ok(None);
    }
    let file = fs.open(&path, OpenMode::ReadOnly)?;
    let mut bytes = vec![0; usize::try_from(file.size()?).map_err(|_| malformed(dir, "is too long"))?];
    file.read_exact_at(&mut bytes, 0)?;
    let text = String::from_utf8(bytes).map_err(|_| malformed(dir, "is not text"))?;
    Ok(Some(text.trim().to_owned()))
}

/// \[EXTENSION\] What the member file of `dir` of `fs` records, if it has
/// one (RULES.md D3670). A member made in place is recorded by the member
/// it takes, `number=host:port`.
///
/// # Errors
///
/// As `member_file_text`; SQLCODE -916 if it records none of the three.
pub fn recorded_kind(fs: &dyn FileSystem, dir: &Path) -> Result<Option<DirectoryKind>> {
    let Some(text) = member_file_text(fs, dir)? else { return Ok(None) };
    if text == STANDALONE {
        Ok(Some(DirectoryKind::Standalone))
    } else if text == MEMBER || text.contains('=') {
        Ok(Some(DirectoryKind::Member))
    } else {
        Err(malformed(dir, "records neither a database kept alone nor a member"))
    }
}

/// The member file of `dir` malformed, as `why` says (SQLCODE -916).
fn malformed(dir: &Path, why: &str) -> SqlError {
    SqlError::new(Code::Corrupt, format!("[EXTENSION] RULES.md D3670: the member file of {} {why}", dir.display()))
}

/// The refusal of a first opening expecting `expected` of `dir`, which
/// records the other kind (SQLCODE -910). It names the remedy.
fn refused(dir: &Path, expected: DirectoryKind) -> SqlError {
    let shown = dir.display();
    api(match expected {
        DirectoryKind::Member => format!(
            "[EXTENSION] RULES.md D3670: {shown} holds a database kept by no group, as its member file records, so it is not started as a \
             member. A database kept alone becomes a member by ALTER DATABASE REPLICATION MEMBERS, and a new member starts over an empty \
             directory"
        ),
        DirectoryKind::Standalone => format!(
            "[EXTENSION] RULES.md D3670: {shown} holds a member of a replica group, as its member file records, so it is not opened alone. \
             Start it as its member, with REPLICATION.REPLICA and REPLICATION.MEMBERS set, take it out as a group of one by turboreld \
             alone, or restore a backup of its group into a new directory to keep its data alone"
        ),
    })
}

/// What `dir` of `fs` records, if anything, refused if it records another
/// kind than `expected`.
///
/// # Errors
///
/// SQLCODE -910 if it records the other kind; as `recorded_kind`.
fn checked(fs: &dyn FileSystem, dir: &Path, expected: DirectoryKind) -> Result<Option<DirectoryKind>> {
    let recorded = recorded_kind(fs, dir)?;
    if recorded.is_some_and(|recorded| recorded != expected) {
        return Err(refused(dir, expected));
    }
    Ok(recorded)
}

/// Writes `kind`, if it is given, as the member file of `dir` of `fs`.
///
/// # Errors
///
/// As `record_member_file`.
pub(in crate::db) fn record_if(fs: &dyn FileSystem, dir: &Path, kind: Option<DirectoryKind>) -> Result<()> {
    kind.map_or(Ok(()), |kind| record_member_file(fs, dir, kind.word()))
}

impl Database {
    /// \[EXTENSION\] Checks, as a first opening of `mode` begins, that `dir`
    /// of `fs` records no other kind than `mode` expects, and keeps that
    /// kind for the opening (RULES.md D3670). Nothing is read or changed
    /// before.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if it records the other kind; as `recorded_kind`.
    pub(in crate::db) fn directory_awaited(&self, fs: &dyn FileSystem, dir: &Path, mode: Mode) -> Result<()> {
        let expected = DirectoryKind::of(mode);
        checked(fs, dir, expected)?;
        *lock(&self.storages().awaited().0)? = Some(expected);
        Ok(())
    }

    /// \[EXTENSION\] The kind to record in `dir` of `fs`, locked as the
    /// opening that takes it, if it is a first opening and the directory
    /// records none yet (RULES.md D3670). A staged record a crash left is
    /// removed, and the record is checked again, as another process may
    /// have written it before the lock was taken. An opening in place
    /// finds no kind kept and checks nothing, as its first did.
    ///
    /// # Errors
    ///
    /// As `directory_awaited`; SQLCODE -915 if the staged record cannot be
    /// removed.
    pub(in crate::db) fn unrecorded(&self, fs: &dyn FileSystem, dir: &Path) -> Result<Option<DirectoryKind>> {
        let Some(expected) = lock(&self.storages().awaited().0)?.take() else { return Ok(None) };
        let staged = dir.join(MEMBER_STAGED);
        if fs.exists(&staged)? {
            fs.remove(&staged)?;
        }
        Ok(checked(fs, dir, expected)?.is_none().then_some(expected))
    }
}
