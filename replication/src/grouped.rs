//! \[EXTENSION\] A database kept by no group made a group of one in place
//! (RULES.md D2930, D2932). The core closes the database cleanly, so its
//! files hold every change and its log need hold none
//! (`Database::regroup`). The journal of its replica is then written
//! here, beginning where the database's log ended. It holds no record, and
//! the state of a replica alone normal in view 0 of epoch 0, the member
//! its node takes. Opened, the replica is made from it (`Vr::restart`),
//! changes its view alone and serves, and the database follows the log
//! from where its files hold it.
//!
//! \[DESIGN\] The journal is written in a directory of its own, then
//! takes the place of the database's log. The member file, `member` in the
//! directory, written last, names the member its node takes, so the node
//! started again is that member though its settings name none. Each step
//! is one rename or one file, so a crash leaves the directory as one of
//! two. With no member file it is the database alone, its log moved aside
//! put back (`settle`). With one it is the group of one, the old log
//! removed.

use std::path::Path;
use std::sync::Arc;

use turborel::db::StorePlace;
use turborel::disk::io::{Durability, FileSystem, OpenMode};
use turborel::error::{Code, Result, SqlError};
use turborel::log::{FileLog, FileLogOptions, Log};

use crate::vr::frame::ViewState;
use crate::{Journal, LogJournal, Lsn, Member, ReplicaId};

/// \[EXTENSION\] The file naming the member a directory made a group of
/// one in place is, as `number=host:port` on one line.
pub use turborel::db::MEMBER_FILE;

/// \[DESIGN\] Where the new journal is written before it takes the log's
/// place.
const STAGED: &str = "log.group";

/// \[DESIGN\] Where the database's log is moved as the journal takes its
/// place, until the member file is written.
const SET_ASIDE: &str = "log.alone";

/// The database's log, and the replica's journal once it is made.
const LOG: &str = "log";

/// An error of a directory made a group, or its member file (SQLCODE
/// -910), saying `why`.
fn refused(why: &str) -> SqlError {
    SqlError::new(Code::Api, format!("[EXTENSION] RULES.md D2932: {why}"))
}

/// \[EXTENSION\] Begins `journal`, which holds nothing, as the journal of
/// `me` alone, its records beginning at `at`, the position after the last
/// of the log its database holds in its files (RULES.md D2932). The
/// positions before are let go, and the state is of view 0 of epoch 0,
/// normal, `me` its one member and primary. Made from it, the replica
/// changes its view alone and serves (`Vr::restart`).
///
/// # Errors
///
/// SQLCODE -910 if `at` is 0, as a log holds no record there. The
/// journal's.
pub fn begin_alone(journal: &mut dyn Journal, at: Lsn, me: &Member) -> Result<()> {
    let before = at.0.checked_sub(1).ok_or_else(|| refused("a log of a database closed cleanly ends past 0"))?;
    journal.retain(Lsn(before))?;
    let state = ViewState {
        epoch: 0,
        began: 0,
        configuration: vec![me.clone()],
        highest: me.id.0,
        view: 0,
        normal_view: 0,
        commit: before,
        removed: false,
    };
    journal.persist_state(&state.encode())?;
    journal.flush()?;
    Ok(())
}

/// \[EXTENSION\] Whether a group whose change of members keeps `kept` of
/// its members, normal, and names `members` in all, lets its new members
/// join (RULES.md D2935). A new member joins by recovery, which waits for
/// the answers of f + 1 of the members it names, the quorum's f of
/// `members` [VRR §4.3]. A member recovering answers none, so the members
/// kept must be f + 1 of them. A group of one so adds one member at a
/// time.
#[must_use]
pub fn joinable(kept: usize, members: usize) -> bool {
    let f = members.saturating_sub(1).checked_div(2).unwrap_or(0);
    kept > f
}

/// \[EXTENSION\] Makes the directory at `place` the directory of `me`
/// alone, as the module's documentation tells (RULES.md D2932). Its
/// database, closed cleanly, holds every record of its log before
/// `through`. The journal is a file log of the default options and the database's
/// formats, as the group's log storage keeps it (`GroupLogs::in_files`).
///
/// # Errors
///
/// SQLCODE -915 if a file cannot be written or moved, the directory then
/// left as it was. As `begin_alone`.
pub fn group_directory(place: &StorePlace<'_>, through: Lsn, me: &Member) -> Result<()> {
    let fs = &**place.fs;
    let (staged, log, aside) = (place.dir.join(STAGED), place.dir.join(LOG), place.dir.join(SET_ASIDE));
    remove_if_there(fs, &staged)?;
    let options = FileLogOptions { pipeline: place.formats.pipeline.clone(), ..FileLogOptions::default() };
    let file = FileLog::create(Arc::clone(place.fs), &staged, Arc::clone(&place.formats.hash), options)?;
    let written: Arc<dyn Log> = Arc::new(file);
    let (mut journal, _) = LogJournal::open(Arc::clone(&written))?;
    begin_alone(&mut journal, through, me)?;
    drop(journal);
    drop(written);
    fs.rename(&log, &aside)?;
    let moved = fs.rename(&staged, &log).and_then(|()| write_member(fs, place.dir, me));
    if let Err(failed) = moved {
        // Put back as it was. The failure is what is told, and a crash
        // here is settled as the node starts.
        let _ = settle(fs, place.dir);
        return Err(failed);
    }
    fs.remove_tree(&aside)
}

/// Writes the member file naming `me` in `dir`, durably.
fn write_member(fs: &dyn FileSystem, dir: &Path, me: &Member) -> Result<()> {
    let path = dir.join(MEMBER_FILE);
    if fs.exists(&path)? {
        fs.remove(&path)?;
    }
    let file = fs.open(&path, OpenMode::CreateNew)?;
    file.write_all_at(format!("{}={}\n", me.id.0, me.address).as_bytes(), 0)?;
    file.sync(Durability::Full)?;
    drop(file);
    fs.sync_dir(dir)
}

/// Removes the directory `path`, if it is there.
fn remove_if_there(fs: &dyn FileSystem, path: &Path) -> Result<()> {
    if fs.exists(path)? {
        fs.remove_tree(path)?;
    }
    Ok(())
}

/// \[EXTENSION\] Settles the directory `dir` as a node starts, before its
/// database is opened (RULES.md D2932), and gives the member its member
/// file names, if it has one. With the file, the directory is the group's
/// of one, and the log set aside and the journal staged, if a crash left
/// either, are removed. Without it, a log set aside is the database's, and
/// is put back in place of a journal moved there.
///
/// # Errors
///
/// SQLCODE -915 if a file cannot be read, moved or removed; -910 if the
/// member file is not `number=host:port`.
pub fn settle(fs: &dyn FileSystem, dir: &Path) -> Result<Option<Member>> {
    let (staged, log, aside) = (dir.join(STAGED), dir.join(LOG), dir.join(SET_ASIDE));
    let member = read_member(fs, &dir.join(MEMBER_FILE))?;
    if member.is_none() && fs.exists(&aside)? {
        remove_if_there(fs, &log)?;
        fs.rename(&aside, &log)?;
    }
    remove_if_there(fs, &aside)?;
    remove_if_there(fs, &staged)?;
    Ok(member)
}

/// \[EXTENSION\] The member the member file of `dir` names, if it has one,
/// read without settling `dir`, as by a command on a stopped node that
/// takes its directory only once it holds it (RULES.md D2937).
///
/// # Errors
///
/// As `settle`.
pub fn named(fs: &dyn FileSystem, dir: &Path) -> Result<Option<Member>> {
    read_member(fs, &dir.join(MEMBER_FILE))
}

/// The member the file at `path` names, if it is there.
fn read_member(fs: &dyn FileSystem, path: &Path) -> Result<Option<Member>> {
    if !fs.exists(path)? {
        return Ok(None);
    }
    let file = fs.open(path, OpenMode::ReadOnly)?;
    let mut bytes = vec![0; usize::try_from(file.size()?).map_err(|_| refused("the member file is too long"))?];
    file.read_exact_at(&mut bytes, 0)?;
    let text = String::from_utf8(bytes).map_err(|_| refused("the member file is not text"))?;
    let (number, address) = text.trim().split_once('=').ok_or_else(|| refused("the member file is not number=host:port"))?;
    let id = number.trim().parse().map_err(|_| refused("the member file names no member number"))?;
    Ok(Some(Member { id: ReplicaId(id), address: address.trim().to_owned() }))
}
