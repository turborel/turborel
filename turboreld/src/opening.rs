//! The database of `turboreld` opened and settled (RULES.md D36, D57). It
//! is opened from its directory as itself, or as the replica its settings
//! name, its node started with the server. Its settings given at start are
//! set once the server is made, with the owner `--owner` names where it has
//! none. On a
//! replica that waits until it serves as primary.

use std::path::Path;

use tokio::runtime::Runtime;
use turborel::db::{Database, OpenOptions};
use turborel_server::cluster::{self, Role};
use turborel_server::replication::{self, Replication};

use crate::{Config, Store, config_file, users};

/// Sets the settings `late` once the server is made, the server's own
/// declared by `Server::new` among them (RULES.md D36). So its verifiers
/// are told SERVER.PASSWORD_ITERATIONS as given here, as every plug-in is
/// told its settings. It also makes the owner `--owner` names, unless the
/// database has one (D1449). On a replica `node`, which logs them, both
/// wait until it serves as primary, on `runtime` (RULES.md D57).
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
        let (deferred, owner) = (late.iter().map(|g| (*g).clone()).collect::<Vec<_>>(), config.owner.clone());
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

/// \[EXTENSION\] What a database's node is started as: a replica, a node
/// of a cluster, or neither (RULES.md D57, D3104).
#[derive(Default)]
pub(crate) struct Node {
    /// Its replica, if it is one.
    pub(crate) replica: Option<Replication>,
    /// Its node of a cluster, if it is one.
    cluster: Option<cluster::Node>,
}

impl Node {
    /// Stops it before `db` closes.
    ///
    /// # Errors
    ///
    /// Why its replica or its cluster node could not be stopped.
    pub(crate) fn stop(&self, db: &Database) -> Result<(), String> {
        let stopped = self.replica.as_ref().map_or(Ok(()), |node| node.stop(db).map_err(|e| format!("cannot stop the replica: {e}")));
        let left = self.cluster.as_ref().map_or(Ok(()), |node| node.stop(db).map_err(|e| format!("cannot stop the cluster node: {e}")));
        stopped.and(left)
    }
}

/// Whether a replica sets the setting `name` before it opens as well as
/// after, as it is read before (`replication::read_before_open`) or holds
/// the replica's clients off while it serves as a backup (RULES.md D2486).
pub(crate) fn before_open(name: &str) -> bool {
    replication::read_before_open(name) || turborel::settings::is_hold(name)
}

/// Whether the setting `name` of `db` is read as a database is created or
/// opened, and so set before it is.
pub(crate) fn read_as_opened(db: &Database, name: &str) -> bool {
    let settings = db.settings().unwrap_or_default();
    settings
        .iter()
        .find(|l| l.definition.name.eq_ignore_ascii_case(name.trim()))
        .is_some_and(|l| turborel::settings::read_as_opened(&l.definition))
}

/// Opens `db` from `dir`, as the replica its settings name if they name
/// one (RULES.md D57), as the node of a cluster they name if they name one
/// (RULES.md D3104), else as itself. A replica's or cluster node's node is
/// started on `runtime`, which a server has and a command on the directory
/// has not. Its group is new if `--owner` was given (`new_group`) and the
/// database is created in `dir`.
///
/// # Errors
///
/// Why it could not be opened, for the operator. A replicated database is
/// managed through its primary, not by a command on its directory, and so
/// is a compute node's.
pub(crate) fn opened(db: &Database, dir: &Path, runtime: Option<&Runtime>, new_group: bool) -> Result<Node, String> {
    let failed = |e: turborel::error::SqlError| format!("cannot open {}: {e}", dir.display());
    // A host plug-in's file system, if PLUGINS.HOST started one (RULES.md D251).
    let fs = db.file_system().map_err(failed)?;
    if cluster::clustered(db) {
        return clustered(db, dir, runtime);
    }
    let Some(runtime) = runtime else {
        if replication::replicated(db) {
            return Err("the database is replicated: it is managed through its primary, by SQL, not by a command on its directory".into());
        }
        db.open_files(&fs, dir, &OpenOptions::default()).map_err(failed)?;
        return Ok(Node::default());
    };
    let Some(prepared) = replication::prepare(db, dir, new_group).map_err(failed)? else {
        db.open_files(&fs, dir, &OpenOptions::default()).map_err(failed)?;
        return Ok(Node::default());
    };
    let holds = db.open_following(&fs, dir, &OpenOptions::default()).map_err(failed)?;
    let node = prepared.start(db, runtime.handle(), holds).map_err(|e| format!("cannot start the replica: {e}"))?;
    Ok(Node { replica: Some(node), cluster: None })
}

/// \[EXTENSION\] Opens `db` as the node of a cluster its settings name
/// (RULES.md D3104). A log or page node's own database is opened from
/// `dir` as itself, and its node started on `runtime`. A compute node's
/// database is the range's, opened by its node, `dir` unused.
///
/// # Errors
///
/// Why it could not be opened or started, for the operator.
fn clustered(db: &Database, dir: &Path, runtime: Option<&Runtime>) -> Result<Node, String> {
    let failed = |e: turborel::error::SqlError| format!("cannot open {}: {e}", dir.display());
    let role = cluster::role(db);
    if role != Role::Compute {
        let fs = db.file_system().map_err(failed)?;
        db.open_files(&fs, dir, &OpenOptions::default()).map_err(failed)?;
    }
    let Some(runtime) = runtime else {
        if role == Role::Compute {
            return Err(
                "the database is a compute node's: it is managed through the node, by SQL, not by a command on its directory".into()
            );
        }
        return Ok(Node::default());
    };
    let node = cluster::start(db, dir, runtime.handle()).map_err(|e| format!("cannot start the cluster node: {e}"))?;
    Ok(Node { replica: None, cluster: node })
}
