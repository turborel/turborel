//! The database of `turboreld` opened and settled (RULES.md D36, D57). It
//! is opened from its directory as itself, or as the replica its settings
//! name, its node started with the server. Its settings given at start are
//! set once the server is made, with the owner `--owner` names where it has
//! none. On a replica that waits until it serves as primary, and on a
//! follower until it takes its range as a standby (RULES.md D4070), but
//! for the node's own settings, which every member sets at once (RULES.md
//! D3320). A database opened as itself by a server may be made a group of
//! one in place, its node then kept until the server stops (RULES.md
//! D2930, `Grown`). One opened as itself by a server is opened again in
//! place once its log fails, as a full disk fails it (RULES.md D3820).

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use tokio::runtime::{Handle, Runtime};
use turborel::db::{Database, OpenOptions};
use turborel_server::cluster::{self, Role};
use turborel_server::replication::{self, Replication};

use crate::ranges::RangeDatabases;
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
    /// \[EXTENSION\] What tells whether it writes its database's log, if
    /// another may write it. That is a replica, which writes once it serves
    /// as primary (RULES.md D57). A compute node's or follower's own
    /// database is in memory and its own, each range's a database beside it
    /// that waits on its own (`ranges.rs`, RULES.md D4125).
    fn writing(&self) -> Option<users::Writing> {
        self.replica.as_ref().map(users::Writing::of_replica)
    }

    /// \[EXTENSION\] Has a compute node or a follower serve its ranges'
    /// databases beside the default through `databases` (RULES.md D4120).
    ///
    /// # Errors
    ///
    /// Why a range could not be served, for the operator.
    pub(crate) fn serve(&self, databases: &turborel_server::databases::Databases) -> Result<(), String> {
        let served = self.cluster.as_ref().map_or(Ok(()), |node| node.serve(databases));
        served.map_err(|e| format!("cannot serve the node's ranges: {e}"))
    }
}

/// Stops `db`'s node before `db` closes, the replica or cluster node
/// started with it if its settings named one, and the replica `grown`
/// keeps if it was made a group in place.
///
/// # Errors
///
/// Why it could not be stopped, for the operator.
pub(crate) fn stop_node(db: &Database, node: &Node, grown: &Grown) -> Result<(), String> {
    let made = grown.lock().unwrap_or_else(PoisonError::into_inner).take();
    let stopped = node.replica.as_ref().map_or(Ok(()), |node| node.stop(db));
    let stopped = stopped.and_then(|()| made.map_or(Ok(()), |made| made.stop(db))).map_err(|e| format!("cannot stop the replica: {e}"));
    let left = node.cluster.as_ref().map_or(Ok(()), |node| node.stop(db).map_err(|e| format!("cannot stop the cluster node: {e}")));
    stopped.and(left)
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
/// database has one (D1449). On a `node` whose log another may write, a
/// replica or a follower, both wait until it writes the log, on `runtime`
/// (RULES.md D57, D4070), but for the node's own settings, set at once on
/// a backup and a follower too (D3320). That work is returned, to begin
/// once the server serves the database, its share made and the memory
/// limit followed (RULES.md D1619, D3450).
///
/// # Errors
///
/// A setting refused, or the owner not made (`users::make_owner`).
pub(crate) fn settled<'a>(
    config: &Config,
    db: &'a Database,
    (node, runtime): (&Node, Option<&'a Runtime>),
    late: &[&config_file::Given],
) -> Result<Option<Begin<'a>>, String> {
    if let (Store::Dir(_), Some(writing), Some(runtime)) = (&config.store, node.writing(), runtime) {
        let (own, deferred): (Vec<&config_file::Given>, Vec<_>) = late.iter().partition(|g| crate::of_the_node(db, &g.name));
        own.iter().try_for_each(|g| g.set(db))?;
        let (deferred, owner) = (deferred.into_iter().map(|g| (*g).clone()).collect::<Vec<_>>(), config.owner.clone());
        return Ok(Some(Box::new(move || {
            users::once_serving(
                db,
                writing,
                runtime.handle(),
                ("the settings given at start", move |primary| {
                    deferred.iter().try_for_each(|g| g.set(primary))?;
                    owner.as_ref().map_or(Ok(()), |owner| users::make_owner_unless_owned(primary, owner))
                }),
            );
        })));
    }
    late.iter().try_for_each(|g| g.set(db))?;
    config.owner.as_ref().map_or(Ok(()), |owner| users::make_owner_unless_owned(db, owner))?;
    Ok(None)
}

/// \[DESIGN\] The work a program does on its default database once the
/// server serves it, if it has any (`settled`, RULES.md D3450).
pub(crate) type Begin<'a> = Box<dyn FnOnce() + 'a>;

/// Whether a replica sets the setting `name` before it opens as well as
/// after, as it is read before (`replication::read_before_open`) or holds
/// the replica's clients off while it serves as a backup (RULES.md D2486).
pub(crate) fn before_open(name: &str) -> bool {
    replication::read_before_open(name) || turborel::settings::is_hold(name)
}

/// Whether the setting `name` of `db` is read as a database is created or
/// opened, and so set before it is. Every CLUSTER setting is, as a node
/// starts as it opens, those a page node takes while it runs too (RULES.md
/// D3602).
pub(crate) fn read_as_opened(db: &Database, name: &str) -> bool {
    if name.trim().get(..8).is_some_and(|head| head.eq_ignore_ascii_case("CLUSTER.")) {
        return true;
    }
    let settings = db.settings().unwrap_or_default();
    settings
        .iter()
        .find(|l| l.definition.name.eq_ignore_ascii_case(name.trim()))
        .is_some_and(|l| turborel::settings::read_as_opened(&l.definition))
}

/// Opens `db` from `dir`, as the replica its settings name if they name
/// one (RULES.md D57), as the node of a cluster they name if they name one
/// (RULES.md D3104), else as itself. A replica's or cluster node's node is
/// started on `hearing`'s runtime, which a server has and a command on the
/// directory has not. Its group is new if `--owner` was given (`new_group`) and the
/// database is created in `dir`. A database opened as itself by a server
/// may be made a group in place, its node kept in the `Grown` given back
/// (RULES.md D2930). A compute node's or follower's default range takes
/// the database's settings of `given`, those given at start (RULES.md
/// D4262).
///
/// # Errors
///
/// Why it could not be opened, for the operator. A replicated database is
/// managed through its primary, not by a command on its directory, and so
/// is a compute node's.
pub(crate) fn opened(
    db: &Database,
    dir: &Path,
    hearing: Option<(&Runtime, &crate::signals::Retaken)>,
    (config, given): (&Config, &[config_file::Given]),
) -> Result<(Node, Grown), String> {
    let new_group = config.owner.is_some();
    let failed = |e: turborel::error::SqlError| format!("cannot open {}: {e}", dir.display());
    // A host plug-in's file system, if PLUGINS.HOST started one (RULES.md D251).
    let fs = db.file_system().map_err(failed)?;
    let grown = Grown::default();
    if cluster::clustered(db) {
        return Ok((clustered(db, dir, hearing, (config, given))?, grown));
    }
    let Some((runtime, retaken)) = hearing else {
        if replication::replicated(db) {
            return Err("the database is replicated: it is managed through its primary, by SQL, not by a command on its directory".into());
        }
        db.open_files(&fs, dir, &OpenOptions::default()).map_err(failed)?;
        return Ok((Node::default(), grown));
    };
    let Some(prepared) = replication::prepare(db, dir, new_group).map_err(failed)? else {
        db.open_files(&fs, dir, &OpenOptions::default()).map_err(failed)?;
        // [DESIGN] RULES.md D3820. Opened again in place once its log failed.
        db.reopen_when_stopped().map_err(failed)?;
        offer_grouping(db, dir, runtime.handle(), (&grown, &retaken.members, ""))?;
        return Ok((Node::default(), grown));
    };
    let holds = db.open_following(&fs, dir, &OpenOptions::default()).map_err(failed)?;
    let node = prepared.start(db, runtime.handle(), holds).map_err(|e| format!("cannot start the replica: {e}"))?;
    Ok((Node { replica: Some(node), cluster: None }, grown))
}

/// \[EXTENSION\] Opens `db` as the node of a cluster its settings name
/// (RULES.md D3104). A log or page node's own database is opened from
/// `dir` as itself, and its node started on `hearing`'s runtime. A compute
/// node's or a follower's own database is kept in memory, `dir` unused, and
/// each of its ranges is a database of its own, made as `config` says,
/// the default range given the database's settings of `given` (`ranges.rs`,
/// RULES.md D3606, D4120, D4262).
///
/// # Errors
///
/// Why it could not be opened or started, for the operator.
fn clustered(
    db: &Database,
    dir: &Path,
    hearing: Option<(&Runtime, &crate::signals::Retaken)>,
    (config, given): (&Config, &[config_file::Given]),
) -> Result<Node, String> {
    let failed = |e: turborel::error::SqlError| format!("cannot open {}: {e}", dir.display());
    let role = cluster::role(db);
    let ranged = matches!(role, Role::Compute | Role::Follower);
    if !ranged {
        let fs = db.file_system().map_err(failed)?;
        db.open_files(&fs, dir, &OpenOptions::default()).map_err(failed)?;
    }
    let Some((runtime, retaken)) = hearing else {
        if ranged {
            return Err(
                "the database is a compute node's or a follower's: it is managed through the node, by SQL, not by a command on its directory"
                    .into(),
            );
        }
        return Ok(Node::default());
    };
    let databases: Vec<config_file::Given> = given.iter().filter(|g| !crate::of_the_node(db, &g.name)).cloned().collect();
    let maker = Arc::new(RangeDatabases::new(config, runtime.handle().clone(), retaken, databases));
    let node = cluster::start_making(db, dir, (runtime.handle(), maker)).map_err(|e| format!("cannot start the cluster node: {e}"))?;
    Ok(Node { replica: None, cluster: node })
}
