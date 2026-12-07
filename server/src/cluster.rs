//! \[EXTENSION\] A node of the cluster's services (RULES.md D3100 to
//! D3109). A database's log, its pages and its compute run apart, each a
//! `turboreld` its settings give a role (CLUSTER.ROLE, `settings/cluster.rs`).
//!
//! - A log node keeps the ranges' logs (`cluster/logs.rs`). Each range is a
//!   group of Viewstamped Replication over the log nodes, whose members
//!   hold the log and no database.
//! - A page node keeps each range's pages (`cluster/pages.rs`). It follows
//!   the range's log into a database in its own store, checkpoints it, and
//!   serves the objects of its checkpoints to compute nodes. It tells the
//!   log nodes the floor below which its checkpoints hold every record.
//! - A compute node writes a range (`cluster/compute.rs`). It keeps no
//!   state of its own. It claims the range's log, fencing the writer before
//!   it, opens the range's database from a page node's newest checkpoint,
//!   read as it needs pages (`cluster/pages_target.rs`), and from the log
//!   after it (`cluster/service_log.rs`), and then writes, its log the
//!   log service's. So a compute node is added, removed or replaced with
//!   no data moved.
//! - A follower serves a range's reads (`cluster/follower.rs`). It opens
//!   the range as a compute node does, claims nothing, and follows the
//!   log as it commits, refusing every change. The writer's queries spread
//!   their parts over the followers, and a standby takes the range once
//!   the writer falls silent (RULES.md D3740 to D3743).
//!
//! A compute node or follower writes or serves each range its
//! CLUSTER.RANGES names, each a database of its own served beside the
//! node's own database, which holds none, and takes the setting while it
//! runs (`cluster/ranged.rs`, RULES.md D4120 to D4128).
//!
//! A page node's ranges are taken on, let go and dropped while it runs
//! (`cluster/pages/live.rs`), and a range made new may be seeded from a
//! backup and the archive (`cluster/pages/seeded.rs`), the seed settings
//! emptied once the seed is done (`cluster/pages/emptied.rs`), and
//! CLUSTER.DROP_RANGES once its drop is (`cluster/pages/drops.rs`).
//!
//! Each range has its own writer, so writes to different ranges commit on
//! different compute nodes. The writers of a spanning database link to
//! each other at their CLUSTER.LISTEN, each serving the branches of the
//! others' transactions on its range (`replication/spans.rs`, RULES.md
//! D3788). Any node sends a
//! client naming a range to the range's writer (`cluster/routing.rs`,
//! RULES.md D3610).
//!
//! Each node shows what it knows of the cluster in INFORMATION_SCHEMA's
//! views CLUSTER_NODES and CLUSTER_RANGES, and a log node in
//! CLUSTER_LOG_GROUPS too (`cluster/shown.rs`, RULES.md D3551 to D3553).
//!
//! A node's links, to a log node or a page node, are its hub's
//! (`replication/net/hub.rs`) and are secured by the member TLS of
//! REPLICATION.TLS. A client's requests are the log service's messages
//! (`turborel_replication::service`), protocol version 1. A node's
//! certificate may bind it to ranges, and a link's requests are then taken
//! only of a range both ends' certificates bind (`cluster/bound.rs`,
//! RULES.md D3590). It names its role too, and a request is taken only of
//! a role that asks it. Unless CLUSTER.CERTIFICATES is OPEN, a certificate
//! naming no role, or a compute node's naming no range, is taken by no
//! node, and no node starts with plain links (`cluster/roles.rs`, RULES.md
//! D3760, D3761). A page node may keep sets of its ranges in stores of
//! their own (`cluster/stores.rs`, RULES.md D3762).

pub mod bound;
pub mod client;
pub mod clock;
pub mod compute;
pub mod follow;
pub mod follower;
pub mod links;
pub mod logs;
pub mod pages;
pub mod pages_target;
pub mod ranged;
pub mod roles;
pub mod routing;
mod seeding;
pub mod service_log;
pub mod shown;
pub mod stores;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use turborel::db::Database;
use turborel::error::{Code, Result, SqlError};
use turborel_replication::ReplicaId;

use crate::replication::members_of;
use crate::settings::cluster::{
    ADDRESS, COMPUTE, DROP_RANGES, FOLLOWER, KEEP_SECONDS, LISTEN, LOG, LOG_NODES, LOG_WAIT_MS, NODE, PAGE_NODES, PAGES,
    RANGE_KEEP_SECONDS, RANGE_STORES, RANGES, REQUEST_BYTES, ROLE, STANDBY, STORE,
};
use crate::settings::{self, RETAIN_BYTES, TICK_MS};

pub use self::seeding::seed_of;

/// \[EXTENSION\] What a node is of the cluster.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// None: its database is its own.
    None,
    /// A log node.
    Log,
    /// A page node.
    Pages,
    /// A compute node.
    Compute,
    /// A follower, serving one range's reads (RULES.md D3606).
    Follower,
}

/// An error of a node's settings.
fn refused(why: &str) -> SqlError {
    SqlError::new(Code::Api, format!("[EXTENSION] RULES.md D3104: {why}"))
}

/// \[EXTENSION\] What `db`'s settings make its node (CLUSTER.ROLE).
pub fn role(db: &Database) -> Role {
    match settings::text(db, ROLE).as_str() {
        LOG => Role::Log,
        PAGES => Role::Pages,
        COMPUTE => Role::Compute,
        FOLLOWER => Role::Follower,
        _ => Role::None,
    }
}

/// \[EXTENSION\] Whether `db`'s settings make its node one of a cluster.
pub fn clustered(db: &Database) -> bool {
    role(db) != Role::None
}

/// \[EXTENSION\] The log nodes CLUSTER.LOG_NODES names, by number.
///
/// # Errors
///
/// SQLCODE -910 if it is malformed or names none.
pub fn log_nodes(db: &Database) -> Result<BTreeMap<ReplicaId, String>> {
    let nodes = members_of(&settings::text(db, LOG_NODES))?;
    if nodes.is_empty() {
        return Err(refused("CLUSTER.LOG_NODES names no log node"));
    }
    Ok(nodes)
}

/// \[EXTENSION\] The page nodes CLUSTER.PAGE_NODES names.
///
/// # Errors
///
/// SQLCODE -910 if it names none.
pub fn page_nodes(db: &Database) -> Result<Vec<String>> {
    let nodes: Vec<String> =
        settings::text(db, PAGE_NODES).split(',').map(str::trim).filter(|n| !n.is_empty()).map(str::to_owned).collect();
    if nodes.is_empty() {
        return Err(refused("CLUSTER.PAGE_NODES names no page node"));
    }
    Ok(nodes)
}

/// \[EXTENSION\] The ranges CLUSTER.RANGES names, each a number from 1.
///
/// # Errors
///
/// SQLCODE -910 if one is not such a number, or none is named.
pub fn ranges(db: &Database) -> Result<Vec<u64>> {
    let ranges = kept_ranges(db)?;
    if ranges.is_empty() {
        return Err(refused("CLUSTER.RANGES names no range"));
    }
    Ok(ranges)
}

/// \[EXTENSION\] The ranges CLUSTER.RANGES names, as `ranges` gives them,
/// none among them, as a page node may keep none (RULES.md D3602).
///
/// # Errors
///
/// SQLCODE -910 if one is not a number from 1.
pub fn kept_ranges(db: &Database) -> Result<Vec<u64>> {
    named_ranges(db, RANGES)
}

/// \[EXTENSION\] The ranges CLUSTER.DROP_RANGES names (RULES.md D3603).
///
/// # Errors
///
/// SQLCODE -910 if one is not a number from 1.
pub fn dropped_ranges(db: &Database) -> Result<Vec<u64>> {
    named_ranges(db, DROP_RANGES)
}

/// The ranges the setting `name` names by commas, each once, in order.
fn named_ranges(db: &Database, name: &str) -> Result<Vec<u64>> {
    let text = settings::text(db, name);
    let mut ranges = Vec::new();
    for part in text.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let range = part.parse::<u64>().ok().filter(|r| *r > 0).ok_or_else(|| refused(&format!("{name} names {part}, not a range")))?;
        if !ranges.contains(&range) {
            ranges.push(range);
        }
    }
    Ok(ranges)
}

/// \[EXTENSION\] Each range's own keep CLUSTER.RANGE_KEEP_SECONDS names,
/// in seconds, by range (RULES.md D3733).
///
/// # Errors
///
/// SQLCODE -910 if a part is not a range from 1, =, and seconds from 1 to
/// CLUSTER.KEEP_SECONDS's greatest, or names a range twice.
pub fn range_keeps(db: &Database) -> Result<BTreeMap<u64, u64>> {
    let text = settings::text(db, RANGE_KEEP_SECONDS);
    let mut keeps = BTreeMap::new();
    for part in text.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let parsed = part.split_once('=').and_then(|(range, seconds)| {
            let range = range.trim().parse::<u64>().ok().filter(|r| *r > 0)?;
            let seconds = seconds.trim().parse::<u64>().ok().filter(|s| (1..=u64::from(u32::MAX)).contains(s))?;
            Some((range, seconds))
        });
        let (range, seconds) = parsed.ok_or_else(|| {
            refused(&format!("{RANGE_KEEP_SECONDS} names {part}, not a range, =, and its seconds from 1 to {}", u32::MAX))
        })?;
        if keeps.insert(range, seconds).is_some() {
            return Err(refused(&format!("{RANGE_KEEP_SECONDS} names range {range} twice")));
        }
    }
    Ok(keeps)
}

/// \[EXTENSION\] The time between the ticks of `db`'s node
/// (REPLICATION.TICK_MS).
pub fn tick(db: &Database) -> Duration {
    Duration::from_millis(u64::try_from(settings::count(db, TICK_MS)).unwrap_or(u64::MAX))
}

/// \[EXTENSION\] How `db`'s settings make a log node, kept in `dir`.
///
/// # Errors
///
/// As `log_nodes`; SQLCODE -910 if CLUSTER.NODE is no log node.
pub fn log_config(db: &Database, dir: &std::path::Path) -> Result<logs::LogConfig> {
    let nodes = log_nodes(db)?;
    let me = ReplicaId(u32::try_from(settings::count(db, NODE)).unwrap_or(u32::MAX));
    let own = nodes.get(&me).cloned().ok_or_else(|| refused(&format!("CLUSTER.NODE {} is no log node of CLUSTER.LOG_NODES", me.0)))?;
    let listen = Some(settings::text(db, LISTEN)).filter(|l| !l.is_empty()).unwrap_or(own);
    let retain_bytes = u64::try_from(settings::count(db, RETAIN_BYTES)).unwrap_or(u64::MAX);
    let hold = log_wait(db).checked_div(2).unwrap_or_default();
    Ok(logs::LogConfig { members: (me, nodes), listen, dir: dir.to_path_buf(), tick: tick(db), retain_bytes, hold })
}

/// \[EXTENSION\] How long a compute node waits for most log nodes to
/// answer (CLUSTER.LOG_WAIT_MS).
pub fn log_wait(db: &Database) -> Duration {
    Duration::from_millis(u64::try_from(settings::count(db, LOG_WAIT_MS)).unwrap_or(u64::MAX))
}

/// \[EXTENSION\] The bytes a node's store caches hold, a compute node's or
/// follower's, or a page node's ranges' together: its STORAGE.CACHE_BYTES,
/// reserved of its memory budget (RULES.md D3920).
pub fn cache_bytes(db: &Database) -> usize {
    settings::count(db, pages::CACHE_BYTES)
}

/// \[EXTENSION\] The bytes of records a node asks the log nodes for at
/// once (CLUSTER.REQUEST_BYTES, RULES.md D3922).
pub fn request_bytes(db: &Database) -> u32 {
    u32::try_from(settings::count(db, REQUEST_BYTES)).unwrap_or(u32::MAX)
}

/// \[EXTENSION\] The address a compute node's claim tells its clients
/// (CLUSTER.ADDRESS).
pub fn address(db: &Database) -> String {
    settings::text(db, ADDRESS)
}

/// \[EXTENSION\] The address a page node takes links at (CLUSTER.LISTEN).
///
/// # Errors
///
/// SQLCODE -910 if none is set.
pub fn listen(db: &Database) -> Result<String> {
    Some(settings::text(db, LISTEN)).filter(|l| !l.is_empty()).ok_or_else(|| refused("CLUSTER.LISTEN names no address for the page node"))
}

/// \[EXTENSION\] A node of a cluster started.
pub enum Node {
    /// A log node.
    Log(logs::LogNode),
    /// A page node.
    Pages(pages::PageNode),
    /// A compute node or a follower, each range it writes or serves a
    /// database of its own (RULES.md D4120).
    Ranges(ranged::RangesNode),
}

impl Node {
    /// \[EXTENSION\] Stops it before `db`, its node's database, closes.
    ///
    /// # Errors
    ///
    /// As the node's stop.
    pub fn stop(&self, _db: &Database) -> Result<()> {
        match self {
            Node::Log(node) => node.stop(),
            Node::Pages(node) => node.stop(),
            Node::Ranges(node) => node.stop(),
        }
        Ok(())
    }

    /// \[EXTENSION\] Has a compute node or a follower serve each of its
    /// ranges' databases beside the default through `databases`, and take
    /// CLUSTER.RANGES from then on while it runs (RULES.md D4120, D4124).
    /// A node of another role serves nothing more.
    ///
    /// # Errors
    ///
    /// As a range's database cannot be served, or the watch's thread made.
    pub fn serve(&self, databases: &crate::databases::Databases) -> Result<()> {
        match self {
            Node::Ranges(node) => node.serve(databases),
            Node::Log(_) | Node::Pages(_) => Ok(()),
        }
    }
}

/// \[EXTENSION\] Starts the node of a cluster `db`'s settings name, kept
/// in `dir`, on `runtime`. A log or page node's own database was opened
/// from `dir` before. None if the settings name no role.
///
/// # Errors
///
/// SQLCODE -910 if the settings are wrong, CLUSTER.CERTIFICATES CLOSED
/// with REPLICATION.TLS OFF among them (RULES.md D3760), or
/// CLUSTER.DEFAULT_RANGE naming a range CLUSTER.RANGES does not (RULES.md
/// D4260); SQLCODE -104,
/// SQLSTATE 28T02, if the node's certificate does not serve its role or
/// bind its ranges, a page or compute node's or a follower's (RULES.md
/// D3590, D3761); as the node fails to start.
pub fn start(db: &Database, dir: &std::path::Path, runtime: &tokio::runtime::Handle) -> Result<Option<Node>> {
    start_making(db, dir, (runtime, Arc::new(ranged::Plain::default())))
}

/// \[EXTENSION\] Starts the node as `start` does, the database of each
/// range a compute node or a follower writes or serves made by `maker`, the
/// program's (RULES.md D4121).
///
/// # Errors
///
/// As `start`'s.
pub fn start_making(
    db: &Database,
    dir: &std::path::Path,
    (runtime, maker): (&tokio::runtime::Handle, Arc<dyn ranged::RangeMaker>),
) -> Result<Option<Node>> {
    match role(db) {
        Role::None => Ok(None),
        Role::Log => {
            roles::own_fits(db, roles::CertifiedRole::Log, &[])?;
            Ok(Some(Node::Log(logs::LogNode::start(db, runtime, log_config(db, dir)?)?)))
        }
        Role::Pages => {
            roles::own_fits(db, roles::CertifiedRole::Pages, &kept_ranges(db)?)?;
            let store = stores::of(db, dir, (&settings::text(db, STORE), &settings::text(db, RANGE_STORES)))?;
            // A drop done before is emptied first, so a range of its number
            // made new since is not refused as dropped (RULES.md D3981).
            let records = pages::records(dir);
            pages::drops_before(db, &records)?;
            let config = pages::PagesConfig { records: Some(records), ..pages_config(db)? };
            Ok(Some(Node::Pages(pages::PageNode::start(db, runtime, store, config)?)))
        }
        Role::Compute | Role::Follower => {
            let named = ranges(db)?;
            ranged_fits(db, &named)?;
            ranged::default_fits(db, &named)?;
            Ok(Some(Node::Ranges(ranged::RangesNode::start(db, maker, runtime)?)))
        }
    }
}

/// \[EXTENSION\] Refuses a compute node or follower of `db`'s settings
/// whose own certificate does not serve its role or bind each of
/// `ranges`, a standby's as a compute node's too (RULES.md D3590, D3761,
/// D4126).
///
/// # Errors
///
/// As `roles::own_fits`.
pub fn ranged_fits(db: &Database, ranges: &[u64]) -> Result<()> {
    if role(db) == Role::Compute {
        return roles::own_fits(db, roles::CertifiedRole::Compute, ranges);
    }
    roles::own_fits(db, roles::CertifiedRole::Follower, ranges)?;
    if follow_config(db).standby {
        roles::own_fits(db, roles::CertifiedRole::Compute, ranges)?;
    }
    Ok(())
}

/// \[EXTENSION\] How `db`'s settings make a page node.
///
/// # Errors
///
/// SQLCODE -910 if the settings are wrong.
pub fn pages_config(db: &Database) -> Result<pages::PagesConfig> {
    let (kept, dropped) = (kept_ranges(db)?, dropped_ranges(db)?);
    if let Some(both) = kept.iter().find(|r| dropped.contains(r)) {
        return Err(refused(&format!("range {both} is named by CLUSTER.RANGES and CLUSTER.DROP_RANGES both")));
    }
    range_keeps(db)?;
    Ok(pages::PagesConfig {
        listen: listen(db)?,
        ranges: kept,
        log_nodes: log_nodes(db)?,
        tick: tick(db),
        log_wait: log_wait(db),
        keep_seconds: u64::try_from(settings::count(db, KEEP_SECONDS)).unwrap_or(u64::MAX),
        request_bytes: request_bytes(db),
        cache_bytes: cache_bytes(db),
        seed: seed_of(db)?,
        records: None,
    })
}

/// \[EXTENSION\] What `db`'s settings have a follower do beside following
/// (RULES.md D3740, D3743): take a part's links at CLUSTER.LISTEN, if it
/// names an address, and stand by if CLUSTER.STANDBY is ON.
pub fn follow_config(db: &Database) -> follower::FollowConfig {
    let listen = Some(settings::text(db, LISTEN)).filter(|l| !l.is_empty());
    follower::FollowConfig { listen, standby: settings::text(db, STANDBY) == turborel::settings::ON }
}

/// \[EXTENSION\] How `db`'s settings make the writer, or a follower, of
/// range `range`, one of those CLUSTER.RANGES names (RULES.md D4120).
///
/// # Errors
///
/// SQLCODE -910 if the settings are wrong.
pub fn compute_config(db: &Database, range: u64) -> Result<compute::ComputeConfig> {
    Ok(compute::ComputeConfig {
        range,
        log_nodes: log_nodes(db)?,
        page_nodes: page_nodes(db)?,
        address: address(db),
        link: settings::text(db, LISTEN),
        tick: tick(db),
        log_wait: log_wait(db),
        // Each step of a start waits for the log or page nodes to answer,
        // as long as a node waits for them (RULES.md D3923).
        patience: log_wait(db),
        cache_bytes: cache_bytes(db),
        request_bytes: request_bytes(db),
    })
}

#[cfg(test)]
mod tests;
