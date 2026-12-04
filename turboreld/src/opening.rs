//! The database of `turboreld` opened and settled (RULES.md D36, D57). It
//! is opened from its directory as itself, or as the replica its settings
//! name, its node started with the server. Its settings given at start are
//! set once the server is made, with the owner `--owner` names where it has
//! none. On a replica that waits until it serves as primary, but for the
//! node's own settings, which every member sets at once (RULES.md D3320). A database opened as
//! itself by a server may be made a group of one in place, its node then
//! kept until the server stops (RULES.md D2930, `Grown`).

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use tokio::runtime::{Handle, Runtime};
use turborel::db::{Database, OpenOptions};
use turborel_server::replication::{self, Replication};

use crate::signals::Members;
use crate::{Config, Store, config_file, users};

/// \[EXTENSION\] Where the node of a database made a group of one in place
/// is kept, until its server stops it before the database closes (RULES.md
/// D2930).
pub(crate) type Grown = Arc<Mutex<Option<Replication>>>;

/// \[EXTENSION\] Has ALTER DATABASE REPLICATION MEMBERS make `db`, opened
/// from `dir` as itself, a group of one in place, its node run on
/// `runtime` (`replication::offer_grouping`, RULES.md D2930). The node is
/// kept in `grown`, and its transport in `members` under `name`, for
/// SIGHUP to take its TLS again.
///
/// # Errors
///
/// Why the grouping could not be set, for the operator.
pub(crate) fn offer_grouping(
    db: &Database,
    dir: &Path,
    runtime: &Handle,
    (grown, members, name): (&Grown, &Members, &str),
) -> Result<(), String> {
    let (grown, members, name) = (Arc::clone(grown), Arc::clone(members), name.to_owned());
    let keep: replication::Keep = Arc::new(move |node: Replication| {
        members.lock().unwrap_or_else(PoisonError::into_inner).insert(name.clone(), Arc::clone(node.transport()));
        *grown.lock().unwrap_or_else(PoisonError::into_inner) = Some(node);
    });
    replication::offer_grouping(db, dir, runtime, keep).map_err(|e| format!("cannot offer {} a group: {e}", dir.display()))
}

/// Stops `db`'s node before `db` closes, the one started with it if its
/// settings named one, else the one `grown` keeps if it was made a group in
/// place.
///
/// # Errors
///
/// Why it could not be stopped, for the operator.
pub(crate) fn stop_node(db: &Database, node: Option<&Replication>, grown: &Grown) -> Result<(), String> {
    let made = grown.lock().unwrap_or_else(PoisonError::into_inner).take();
    let stopped = node.map_or(Ok(()), |node| node.stop(db));
    let stopped = stopped.and_then(|()| made.map_or(Ok(()), |made| made.stop(db)));
    stopped.map_err(|e| format!("cannot stop the replica: {e}"))
}

/// Whether `db`, to be opened from `config`'s directory, is a replica,
/// as its settings say, or its directory, made a group of one in place,
/// names its member (`replication::adopt`, RULES.md D2932).
///
/// # Errors
///
/// Why its directory could not be settled, for the operator.
pub(crate) fn adopted(db: &Database, config: &Config) -> Result<bool, String> {
    if let Store::Dir(dir) = &config.store {
        replication::adopt(db, dir).map_err(|e| format!("cannot open {}: {e}", dir.display()))?;
    }
    Ok(replication::replicated(db))
}

/// Sets the settings `late` once the server is made, the server's own
/// declared by `Server::new` among them (RULES.md D36). So its verifiers
/// are told SERVER.PASSWORD_ITERATIONS as given here, as every plug-in is
/// told its settings. It also makes the owner `--owner` names, unless the
/// database has one (D1449). On a replica `node`, which logs them, both
/// wait until it serves as primary, on `runtime` (RULES.md D57), but for
/// the node's own settings, set at once on a backup too (D3320).
///
/// # Errors
///
/// A setting refused, or the owner not made (`users::make_owner`).
pub(crate) fn settled(
    config: &Config,
    db: &Database,
    (node, runtime): (Option<&Replication>, Option<&Runtime>),
    late: &[&config_file::Given],
) -> Result<(), String> {
    if let (Store::Dir(_), Some(node), Some(runtime)) = (&config.store, node, runtime) {
        let (own, deferred): (Vec<&config_file::Given>, Vec<_>) = late.iter().partition(|g| crate::of_the_node(db, &g.name));
        own.iter().try_for_each(|g| g.set(db))?;
        let (deferred, owner) = (deferred.into_iter().map(|g| (*g).clone()).collect::<Vec<_>>(), config.owner.clone());
        users::once_serving(
            db,
            node,
            runtime.handle(),
            ("the settings given at start", move |primary| {
                deferred.iter().try_for_each(|g| g.set(primary))?;
                owner.as_ref().map_or(Ok(()), |owner| users::make_owner_unless_owned(primary, owner))
            }),
        );
        return Ok(());
    }
    late.iter().try_for_each(|g| g.set(db))?;
    config.owner.as_ref().map_or(Ok(()), |owner| users::make_owner_unless_owned(db, owner))
}

/// Opens `db` from `dir`, as the replica its settings name if they name
/// one (RULES.md D57), else as itself. A replica's node is started on
/// `hearing`'s runtime, which a server has and a command on the directory
/// has not. Its group is new if `--owner` was given (`new_group`) and the
/// database is created in `dir`. A database opened as itself by a server
/// may be made a group in place, its node kept in the `Grown` given back
/// (RULES.md D2930).
///
/// # Errors
///
/// Why it could not be opened, for the operator. A replicated database is
/// managed through its primary, not by a command on its directory.
pub(crate) fn opened(
    db: &Database,
    dir: &Path,
    hearing: Option<(&Runtime, &crate::signals::Retaken)>,
    new_group: bool,
) -> Result<(Option<Replication>, Grown), String> {
    let failed = |e: turborel::error::SqlError| format!("cannot open {}: {e}", dir.display());
    // A host plug-in's file system, if PLUGINS.HOST started one (RULES.md D251).
    let fs = db.file_system().map_err(failed)?;
    let grown = Grown::default();
    let Some((runtime, retaken)) = hearing else {
        if replication::replicated(db) {
            return Err("the database is replicated: it is managed through its primary, by SQL, not by a command on its directory".into());
        }
        db.open_files(&fs, dir, &OpenOptions::default()).map_err(failed)?;
        return Ok((None, grown));
    };
    let Some(prepared) = replication::prepare(db, dir, new_group).map_err(failed)? else {
        db.open_files(&fs, dir, &OpenOptions::default()).map_err(failed)?;
        offer_grouping(db, dir, runtime.handle(), (&grown, &retaken.members, ""))?;
        return Ok((None, grown));
    };
    let holds = db.open_following(&fs, dir, &OpenOptions::default()).map_err(failed)?;
    let node = prepared.start(db, runtime.handle(), holds).map_err(|e| format!("cannot start the replica: {e}"))?;
    Ok((Some(node), grown))
}
