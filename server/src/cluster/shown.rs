//! \[EXTENSION\] What a node of the cluster shows of it (RULES.md D3551 to
//! D3553). Each node registers, with its own database, the views
//! INFORMATION_SCHEMA.CLUSTER_NODES, of the nodes it knows, and
//! CLUSTER_RANGES, of the ranges it serves, logs or keeps, and a log node
//! CLUSTER_LOG_GROUPS too, of each range's group of log nodes. A node of
//! no cluster has none of them, as a database of no replica group has no
//! REPLICAS.
//!
//! A node shows what it already knows, kept as it does its work, and asks
//! no other node as a view is read, so a read never waits on a link. Each
//! kind of node tells its own rows (`Cluster`), in `logs/shown.rs`,
//! `pages/shown.rs` and `compute/shown.rs`.
//!
//! A page node shows of each range it keeps its keep and the bytes of its
//! store it holds, now and of its history (RULES.md D3735), as no other
//! node knows them.
//!
//! They are shown as REPLICAS is (RULES.md D2482, D2955, D3008), to the
//! database's owner and a holder of REPLICATION_ADMIN with every address,
//! to a user granted MONITOR and a holder of OPERATOR with each address
//! null, as how the cluster is reached is the owner's to know, and to no
//! one else, who sees no row.

use std::sync::{Arc, Weak};

use turborel::catalog::ColumnDesc;
use turborel::db::Database;
use turborel::error::Result;
use turborel::storage::Row;
use turborel::system::{Seen, SystemTable};
use turborel::value::Value;

use crate::replication::LinkSeen;
use crate::shown::{count, counted, counted_or_null, text};

/// \[DESIGN\] The longest address shown, as REPLICAS shows one.
const ADDRESS_LENGTH: u32 = 1024;
/// \[DESIGN\] The longest list of ranges shown.
const RANGES_LENGTH: u32 = 4096;
/// \[DESIGN\] The longest node kind, `COMPUTE`.
const KIND_LENGTH: u32 = 7;
/// \[DESIGN\] The longest state, `RESTORING` (RULES.md D4101).
const STATE_LENGTH: u32 = 9;
/// \[DESIGN\] The longest role, `PRIMARY` and `UNKNOWN`.
const ROLE_LENGTH: u32 = 7;
/// \[DESIGN\] The length of `YES` and `NO`.
const YES_LENGTH: u32 = 3;
/// \[DESIGN\] The longest failure shown, as long as an address, its
/// message cut there.
const FAILURE_LENGTH: u32 = ADDRESS_LENGTH;

/// \[EXTENSION\] A range's writer serves it, or the node keeps or logs it
/// and has a writer or a primary to follow (RULES.md D3552).
pub const SERVING: &str = "SERVING";
/// \[EXTENSION\] A compute node claims its range and follows its log
/// before it writes.
pub const CLAIMING: &str = "CLAIMING";
/// \[EXTENSION\] The node waits, a compute node to try to serve again, a
/// page node for its range to open, a log node for a primary or a writer.
pub const WAITING: &str = "WAITING";
/// \[EXTENSION\] A compute node found another writer's later claim of its
/// range, and stops.
pub const FENCED: &str = "FENCED";
/// \[EXTENSION\] A page node seeds its range from a backup and the
/// archive before it opens it (RULES.md D3600, D3607).
pub const SEEDING: &str = "SEEDING";
/// \[EXTENSION\] A page node restores its range in place, or a compute
/// node waits for its page node to (RULES.md D3750).
pub const RESTORING: &str = "RESTORING";

/// \[EXTENSION\] A node of the cluster, as a node knows it.
pub struct NodeRow {
    /// LOG, PAGES or COMPUTE.
    pub kind: &'static str,
    /// A log node's number in CLUSTER.LOG_NODES; none of another.
    pub number: Option<u32>,
    /// Its address.
    pub address: String,
    /// Whether it is this node.
    pub is_self: bool,
    /// What this node's links to it show.
    pub link: LinkSeen,
    /// The ranges this node knows it holds.
    pub ranges: Vec<u64>,
}

/// \[EXTENSION\] A range, as a node knows it.
pub struct RangeRow {
    /// Its number.
    pub range: u64,
    /// Where the writer of the claim in force takes clients.
    pub writer: Option<String>,
    /// The claim in force, its epoch.
    pub claim: Option<u64>,
    /// The log node last seen serving as its group's primary.
    pub log_primary: Option<u32>,
    /// The view of its group last known.
    pub view: Option<u64>,
    /// The page node it is read from or kept by.
    pub page_node: Option<String>,
    /// The position the checkpoint it is opened from, or the newest kept,
    /// holds the log through.
    pub checkpoint: Option<u64>,
    /// Through where its log is known committed, or replayed.
    pub log_position: Option<u64>,
    /// SERVING, CLAIMING, WAITING, FENCED or SEEDING.
    pub state: &'static str,
    /// What a page node keeps of it in its store; none on another node.
    pub kept: RangeKept,
    /// A compute node's tries to serve it again that failed in a row, and
    /// the last one's message (RULES.md D4283); none on another node.
    pub tried: (Option<u64>, Option<String>),
}

/// \[EXTENSION\] What a page node keeps of a range in its store (RULES.md
/// D3733, D3735), each none where it is not known.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RangeKept {
    /// The seconds each of its checkpoints is kept.
    pub keep_seconds: Option<u64>,
    /// The bytes of its files as its last manifest names them.
    pub current_bytes: Option<u64>,
    /// The bytes of its history: its checkpoints kept but the newest and
    /// the page versions only they read, once counted.
    pub retained_bytes: Option<u64>,
}

/// \[EXTENSION\] A member of a range's group of log nodes, as a log node
/// knows it.
pub struct GroupRow {
    /// The range.
    pub range: u64,
    /// The member's number.
    pub member: u32,
    /// PRIMARY, BACKUP or UNKNOWN, as REPLICAS tells a role.
    pub role: &'static str,
    /// The group's epoch of members.
    pub epoch: u64,
    /// The view this node knows.
    pub view: Option<u64>,
    /// Of a primary, the member's lag in positions of the log.
    pub lag: Option<u64>,
}

/// \[EXTENSION\] What a node tells of the cluster, a strategy of its kind,
/// chosen as CLUSTER.ROLE is read (R-SAFE-3).
pub trait Cluster: Send + Sync {
    /// The nodes it knows, itself among them.
    fn nodes(&self) -> Vec<NodeRow>;
    /// The ranges it serves, logs or keeps.
    fn ranges(&self) -> Vec<RangeRow>;
    /// The members of each range's group, of a log node; none of another.
    fn groups(&self) -> Vec<GroupRow> {
        Vec::new()
    }
}

/// What a node tells, held weakly. A node holds its database, so views
/// the database keeps that held the node would make a cycle neither ever
/// lets go, and a node stopped tells nothing more.
struct Weakly<T>(Weak<T>);

impl<T: Cluster> Cluster for Weakly<T> {
    fn nodes(&self) -> Vec<NodeRow> {
        self.0.upgrade().map(|node| node.nodes()).unwrap_or_default()
    }
    fn ranges(&self) -> Vec<RangeRow> {
        self.0.upgrade().map(|node| node.ranges()).unwrap_or_default()
    }
    fn groups(&self) -> Vec<GroupRow> {
        self.0.upgrade().map(|node| node.groups()).unwrap_or_default()
    }
}

/// \[EXTENSION\] Registers the views with `db`, a node's database, of what
/// `node` tells, held weakly, CLUSTER_LOG_GROUPS only of a `log` node.
///
/// # Errors
///
/// As `Database::register_system_table`.
pub fn register<T: Cluster + 'static>(db: &Database, node: &Arc<T>, log: bool) -> Result<()> {
    let told: Arc<dyn Cluster> = Arc::new(Weakly(Arc::downgrade(node)));
    db.register_system_table(Box::new(ClusterNodes(Arc::clone(&told))))?;
    db.register_system_table(Box::new(ClusterRanges(Arc::clone(&told))))?;
    if log {
        db.register_system_table(Box::new(ClusterLogGroups(told)))?;
    }
    Ok(())
}

/// Whether the statement's user sees the views' rows, and if it does,
/// whether it sees their addresses, as the module says.
fn seer(seen: &Seen<'_>) -> Option<bool> {
    let owner = seen.administers_replication();
    (owner || seen.may_monitor() || seen.operates()).then_some(owner)
}

/// `YES` or `NO`.
fn yes(is: bool) -> Value {
    Value::Char(if is { "YES" } else { "NO" }.into())
}

/// `s` as text, or null if none.
fn shown(s: Option<&str>) -> Value {
    s.map_or(Value::Null, |s| Value::Char(s.into()))
}

/// `failure` cut at `FAILURE_LENGTH` characters.
fn cut(failure: &str) -> String {
    failure.chars().take(usize::try_from(FAILURE_LENGTH).unwrap_or(usize::MAX)).collect()
}

/// `n` as a count, or null if none.
fn counted_value(n: Option<u64>) -> Value {
    n.map_or(Value::Null, count)
}

/// \[EXTENSION\] INFORMATION_SCHEMA.CLUSTER_NODES.
pub struct ClusterNodes(pub Arc<dyn Cluster>);

impl SystemTable for ClusterNodes {
    fn name(&self) -> &'static str {
        "CLUSTER_NODES"
    }

    fn columns(&self) -> Vec<ColumnDesc> {
        vec![
            text("NODE_KIND", KIND_LENGTH, true),
            counted_or_null("NODE_NUMBER"),
            text("ADDRESS", ADDRESS_LENGTH, false),
            text("IS_SELF", YES_LENGTH, true),
            text("IS_CONNECTED", YES_LENGTH, true),
            counted_or_null("LAST_HEARD_MS"),
            text("RANGES", RANGES_LENGTH, true),
        ]
    }

    fn rows(&self, seen: &Seen<'_>) -> Result<Vec<Row>> {
        let Some(owner) = seer(seen) else { return Ok(Vec::new()) };
        let row = |node: NodeRow| {
            let heard = node.link.heard.map(|at| u64::try_from(at.elapsed().as_millis()).unwrap_or(u64::MAX));
            let ranges: Vec<String> = node.ranges.iter().map(u64::to_string).collect();
            vec![
                Value::Char(node.kind.into()),
                counted_value(node.number.map(u64::from)),
                shown(owner.then_some(node.address.as_str())),
                yes(node.is_self),
                yes(node.is_self || node.link.up),
                counted_value(heard),
                Value::Char(ranges.join(",").into()),
            ]
        };
        Ok(self.0.nodes().into_iter().map(row).collect())
    }
}

/// \[EXTENSION\] INFORMATION_SCHEMA.CLUSTER_RANGES.
pub struct ClusterRanges(pub Arc<dyn Cluster>);

impl SystemTable for ClusterRanges {
    fn name(&self) -> &'static str {
        "CLUSTER_RANGES"
    }

    fn columns(&self) -> Vec<ColumnDesc> {
        vec![
            counted("RANGE_ID"),
            text("WRITER_ADDRESS", ADDRESS_LENGTH, false),
            counted_or_null("CLAIM_EPOCH"),
            counted_or_null("LOG_PRIMARY"),
            counted_or_null("LOG_VIEW_NUMBER"),
            text("PAGE_NODE", ADDRESS_LENGTH, false),
            counted_or_null("CHECKPOINT_POSITION"),
            counted_or_null("LOG_POSITION"),
            text("STATE", STATE_LENGTH, true),
            counted_or_null("KEEP_SECONDS"),
            counted_or_null("CURRENT_BYTES"),
            counted_or_null("RETAINED_BYTES"),
            counted_or_null("FAILED_TRIES"),
            text("LAST_FAILURE", FAILURE_LENGTH, false),
        ]
    }

    fn rows(&self, seen: &Seen<'_>) -> Result<Vec<Row>> {
        let Some(owner) = seer(seen) else { return Ok(Vec::new()) };
        let address = |a: Option<&String>| shown(a.map(String::as_str).filter(|_| owner));
        // A failure may name an address, so it is shown as one is.
        let failure = |f: Option<String>| f.filter(|_| owner).map(|f| cut(&f));
        let row = |range: RangeRow| {
            vec![
                count(range.range),
                address(range.writer.as_ref()),
                counted_value(range.claim),
                counted_value(range.log_primary.map(u64::from)),
                counted_value(range.view),
                address(range.page_node.as_ref()),
                counted_value(range.checkpoint),
                counted_value(range.log_position),
                Value::Char(range.state.into()),
                counted_value(range.kept.keep_seconds),
                counted_value(range.kept.current_bytes),
                counted_value(range.kept.retained_bytes),
                counted_value(range.tried.0),
                shown(failure(range.tried.1).as_deref()),
            ]
        };
        Ok(self.0.ranges().into_iter().map(row).collect())
    }
}

/// \[EXTENSION\] INFORMATION_SCHEMA.CLUSTER_LOG_GROUPS, of a log node.
pub struct ClusterLogGroups(pub Arc<dyn Cluster>);

impl SystemTable for ClusterLogGroups {
    fn name(&self) -> &'static str {
        "CLUSTER_LOG_GROUPS"
    }

    fn columns(&self) -> Vec<ColumnDesc> {
        vec![
            counted("RANGE_ID"),
            counted("MEMBER"),
            text("ROLE", ROLE_LENGTH, true),
            counted("EPOCH"),
            counted_or_null("VIEW_NUMBER"),
            counted_or_null("LAG_LSN"),
        ]
    }

    fn rows(&self, seen: &Seen<'_>) -> Result<Vec<Row>> {
        if seer(seen).is_none() {
            return Ok(Vec::new());
        }
        let row = |group: GroupRow| {
            vec![
                count(group.range),
                count(u64::from(group.member)),
                Value::Char(group.role.into()),
                count(group.epoch),
                counted_value(group.view),
                counted_value(group.lag),
            ]
        };
        Ok(self.0.groups().into_iter().map(row).collect())
    }
}

/// \[EXTENSION\] A count known only once it is past 0, as a claim's epoch,
/// a view or a position that 0 stands for none of.
pub fn past_zero(n: u64) -> Option<u64> {
    (n > 0).then_some(n)
}
