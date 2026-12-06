//! \[EXTENSION\] A database a server opened from its directory as itself,
//! kept by no group, made a group of one in place by ALTER DATABASE
//! REPLICATION MEMBERS (RULES.md D2930, D2933). The server sets the
//! database's grouping as it opens it (`offer_grouping`). The statement
//! asks it, and it makes the node the member of the lowest number the
//! statement names, at the host and port named for it, and its group's
//! one member and primary. The statement then adds the others, which join
//! as any new member does.
//!
//! \[DESIGN\] The node is that member as its node's settings would make
//! it (`prepare`), of one member, its journal begun where the database's
//! log ended (`turborel_replication::grouped`). What would refuse it, as
//! TLS's files not named, its address taken or more members named than
//! can join a group of one (RULES.md D2935), refuses the statement before
//! the database is touched. The node started is kept by the
//! server, which stops it before the database closes. Started again, the
//! node is that member though its settings name none, as its directory
//! names it (`adopt`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::runtime::Handle;
use turborel::db::{Database, Grouping};
use turborel::error::{Code, Result, SqlError};
use turborel::value::{Decimal, Value};
use turborel_replication::grouped::{group_directory, joinable, named, settle};
use turborel_replication::{Member, ReplicaId};

use super::{Replication, Shared, assemble, replicated};
use crate::settings::{self, LISTEN, MEMBERS, REPLICA};

/// \[EXTENSION\] The name of the server's grouping, for diagnostics.
pub const GROUPING: &str = "server grouping";

/// \[DESIGN\] The view timeouts a node made a group of one is given to
/// serve (RULES.md D3923). Its member hears no primary for one view
/// timeout (`VrOptions::view_timeout_ticks`), and then changes the view
/// alone, a quorum of one, at its next turn. The second view timeout
/// covers turns its jobs run late, as the turns of a loaded machine do.
const SERVE_TIMEOUTS: u64 = 2;

/// \[EXTENSION\] What keeps a node made in place, so its server stops it
/// before its database closes (`Replication::stop`).
pub type Keep = Arc<dyn Fn(Replication) + Send + Sync>;

/// An error of a database made a group in place (SQLCODE -910).
fn refused(why: &str) -> SqlError {
    SqlError::new(Code::Api, format!("[EXTENSION] RULES.md D2933: {why}"))
}

/// The grouping of a database a server opened from `dir`, its node run
/// on `runtime` and kept by `keep`.
struct Grouper {
    dir: PathBuf,
    runtime: Handle,
    keep: Keep,
}

/// \[EXTENSION\] Sets the grouping of `db`, opened from `dir` as itself, so
/// ALTER DATABASE REPLICATION MEMBERS makes it a group of one in place, its
/// node run on `runtime` and given to `keep` (RULES.md D2930).
///
/// # Errors
///
/// As `Database::set_grouping`.
pub fn offer_grouping(db: &Database, dir: &Path, runtime: &Handle, keep: Keep) -> Result<()> {
    db.set_grouping(Box::new(Grouper { dir: dir.to_path_buf(), runtime: runtime.clone(), keep }))
}

/// \[EXTENSION\] Settles `db`'s directory `dir` as its node starts
/// (`turborel_replication::grouped::settle`), before `replicated` is asked.
/// A directory made a group of one in place names its member, which `db`
/// takes as REPLICATION.REPLICA and REPLICATION.MEMBERS where its settings
/// name no replica (RULES.md D2932). Its log then names the members since.
///
/// # Errors
///
/// SQLCODE -915 if a file of `dir` cannot be read, moved or removed; -910
/// if its member file is malformed, or a setting is refused.
pub fn adopt(db: &Database, dir: &Path) -> Result<()> {
    let fs = db.file_system()?;
    if !fs.exists(dir)? {
        return Ok(());
    }
    taken_as(db, settle(&*fs, dir)?)
}

/// \[EXTENSION\] As `adopt`, but `dir` is read and not settled, for a
/// command on a stopped node's directory, as `turboreld alone` and `user
/// recover` (RULES.md D2937). A directory made a group of one in place is
/// so the member its file names, its settings naming none.
///
/// # Errors
///
/// As `adopt`.
pub fn adopt_named(db: &Database, dir: &Path) -> Result<()> {
    let fs = db.file_system()?;
    taken_as(db, named(&*fs, dir)?)
}

/// Has `db` take `member` as REPLICATION.REPLICA and REPLICATION.MEMBERS,
/// if there is one and its settings name no replica.
fn taken_as(db: &Database, member: Option<Member>) -> Result<()> {
    let Some(member) = member else { return Ok(()) };
    if replicated(db) {
        return Ok(());
    }
    db.set_setting(REPLICA, &Value::Exact(Decimal::new(i128::from(member.id.0), 0)))?;
    db.set_setting(MEMBERS, &Value::Char(format!("{}={}", member.id.0, member.address).into()))
}

/// The member this node takes of `members`, the one of the lowest number,
/// so it is the primary of the epoch they make, as the first by number is.
fn taken(members: &[(u32, String)]) -> Result<Member> {
    let (id, address) = members.iter().min_by_key(|(id, _)| *id).cloned().ok_or_else(|| refused("no member is named"))?;
    Ok(Member { id: ReplicaId(id), address })
}

/// Whether the node can listen where `db`'s settings have `me` take
/// frames, as a listener bound there and let go at once tells.
fn can_listen(db: &Database, me: &Member) -> Result<()> {
    let listen = Some(settings::text(db, LISTEN)).filter(|l| !l.is_empty()).unwrap_or_else(|| me.address.clone());
    let bound = std::net::TcpListener::bind(listen.as_str());
    bound.map(drop).map_err(|e| SqlError::new(Code::Io, format!("[EXTENSION] RULES.md D2933: cannot listen at {listen}: {e}")))
}

/// The longest a node made a group of one is given to serve, its view
/// timeout `view_timeout` ticks of `tick` each: `SERVE_TIMEOUTS` view
/// timeouts (RULES.md D3923).
pub(super) fn serve_within(tick: Duration, view_timeout: u64) -> Duration {
    tick.saturating_mul(u32::try_from(view_timeout.saturating_mul(SERVE_TIMEOUTS)).unwrap_or(u32::MAX))
}

/// Waits until `node` serves as its group's primary, `tick` its clock's
/// pace, `serve_within` at most.
fn served(node: &Replication, tick: Duration) -> Result<()> {
    let most = serve_within(tick, turborel_replication::VrOptions::default().view_timeout_ticks);
    let began = Instant::now();
    while node.driver().serving().is_none() {
        if let Some(failed) = node.driver().failed() {
            return Err(failed);
        }
        if began.elapsed() > most {
            return Err(refused("the database is a group of one now, but its replica did not serve in time: run the statement again"));
        }
        std::thread::sleep(tick);
    }
    Ok(())
}

impl Grouping for Grouper {
    fn name(&self) -> &'static str {
        GROUPING
    }

    /// As the module's documentation tells.
    fn group(&self, db: &Database, members: &[(u32, String)]) -> Result<()> {
        if !joinable(1, members.len()) {
            return Err(refused("a group of one adds one member at a time: name this node's member and one more, then the next"));
        }
        let me = taken(members)?;
        let alone = BTreeMap::from([(me.id, me.address.clone())]);
        let prepared = assemble(db, &self.dir, (me.id, &alone), false)?;
        if prepared.plugged.0.any() {
            return Err(refused("a node whose replication plug-ins serve is made a member as it starts, by its settings"));
        }
        can_listen(db, &me)?;
        let storage = Box::new(Shared(Arc::clone(&prepared.logs)));
        let holds = db.regroup(storage, &|place, through| group_directory(place, through, &me))?;
        let tick = prepared.tick;
        let node = prepared.start(db, &self.runtime, holds)?;
        let serving = served(&node, tick);
        (self.keep)(node);
        serving
    }
}
