//! \[DESIGN\] The commands on a stopped member of a replica group
//! (RULES.md D2910, D2911, D2914). A replicated database is not opened by
//! a command on its directory, as its catalog changes only through its
//! group's log and its journal is read only as its node starts. So these
//! leave a request in the directory, which the node takes up as it next
//! runs (`turborel_server::replication::staged`).
//!
//! * `user recover` stages the owner's new password, its old one lost. The
//!   node has the group's primary log it, so every member holds it.
//! * `alone` asks the node to start as a new group of one, keeping its
//!   data, which the usual join grows again.
//!
//! The recovery material is the member's directory, taken while no server
//! holds it and holding the member's journal, so the member has run in its
//! group, and the member's own place in the group, as its node presents
//! its certificate to the other members once it runs. Whoever holds both
//! holds every row of the group already, and could serve as its primary.

use std::io::Write;
use std::path::Path;
use std::sync::Arc;

use turborel::db::{Database, LOCK};
use turborel::disk::io::FileSystem;
use turborel::error::SqlError;
use turborel_server::password::Pbkdf2;
use turborel_server::replication::{self, JOURNAL, outcome, staged};

use crate::{Config, Store, config_file};

/// Does `work` on the directory of `config`'s member, a database, the file
/// system and the directory, once the directory is held, and gives what it
/// says. It is none if the settings `config` gives make the database no
/// replica, and nothing is done then.
///
/// # Errors
///
/// What failed, for the operator. The database may not be kept in a
/// directory, a server may hold it, or it may hold no member's journal.
fn on_member(
    config: &Config,
    work: impl FnOnce(&Database, &Arc<dyn FileSystem>, &Path) -> Result<String, String>,
) -> Result<Option<String>, String> {
    let Store::Dir(dir) = &config.store else { return Err("a member's directory is named with --dir".into()) };
    let entries = config_file::entries(config)?;
    let db = Database::new();
    turborel_server::settings::declare(&db).map_err(|e| e.to_string())?;
    turborel_server::databases::declare(&db).map_err(|e| e.to_string())?;
    config_file::given(&db, config, entries)?.iter().try_for_each(|g| g.set(&db))?;
    // A directory made a group in place names its member (RULES.md D2937).
    replication::adopt_named(&db, dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    if !replication::replicated(&db) {
        return Ok(None);
    }
    let failed = |e: SqlError| format!("{}: {e}", dir.display());
    let fs = db.file_system().map_err(failed)?;
    if !fs.exists(&dir.join(JOURNAL)).map_err(failed)? {
        return Err(format!("{} holds no member's journal: name the directory of a member that has run in its group", dir.display()));
    }
    // Held until the request is written, so no server starts meanwhile.
    let held = fs.lock(&dir.join(LOCK)).map_err(|e| format!("{}: a server holds it, so stop the member first: {e}", dir.display()))?;
    let said = work(&db, &fs, dir)?;
    drop(held);
    Ok(Some(said))
}

/// \[DESIGN\] Stages the owner's new password, read by `read`, in the
/// directory of `config`'s member, if its database is a replica, and
/// writes so to `out` (RULES.md D2910). It gives whether it was one. The
/// verifier is made of SERVER.PASSWORD_ITERATIONS as `config` gives it,
/// as the database's own is not read, and names its iterations, so it is
/// proven against whatever the database's setting is. The recovery's
/// outcome is kept STAGED, in place of any earlier recovery's.
///
/// # Errors
///
/// As `on_member`, or the password not read, or the request not written.
pub(crate) fn staged_recovery(
    config: &Config,
    read: &mut dyn FnMut() -> Result<String, String>,
    out: &mut dyn Write,
) -> Result<bool, String> {
    let staged = on_member(config, |db, fs, dir| {
        let verifier = Pbkdf2::of(db).make(&read()?).map_err(|e| e.to_string())?;
        staged::stage_owner_recovery(fs, dir, verifier.as_bytes()).map_err(|e| e.to_string())?;
        // Kept after the request, so a crash between leaves no outcome
        // STAGED of a request that is not there (RULES.md D3272).
        outcome::keep(fs, dir, &outcome::Outcome::staged_now()).map_err(|e| e.to_string())?;
        Ok("the owner's new password is staged: the group's primary logs it once this member runs again".to_owned())
    })?;
    let Some(said) = staged else { return Ok(false) };
    writeln!(out, "{said}").map_err(|e| format!("cannot write: {e}"))?;
    Ok(true)
}

/// \[DESIGN\] Asks the member of `config`, stopped, to start as a new group
/// of one, keeping its data, and writes so to `out` (RULES.md D2914).
///
/// # Errors
///
/// As `on_member`, or the database is no replica, or the request not
/// written.
pub fn run_alone(config: &Config, out: &mut dyn Write) -> Result<(), String> {
    let said = on_member(config, |_, fs, dir| {
        staged::stage_alone(fs, dir).map_err(|e| e.to_string())?;
        Ok("the member starts as a new group of one as it next runs, REPLICATION.MEMBERS naming it alone".to_owned())
    })?
    .ok_or_else(|| "alone takes a member out of its replica group, and REPLICATION.REPLICA names none".to_owned())?;
    writeln!(out, "{said}").map_err(|e| format!("cannot write: {e}"))
}
