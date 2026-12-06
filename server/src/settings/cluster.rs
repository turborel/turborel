//! \[EXTENSION\] The settings of a node of the cluster's services (RULES.md
//! D3100, D3104). A node is a log node, a page node or a compute node, or
//! none, as CLUSTER.ROLE says. They are the node's own, read as it starts,
//! as a replica's are (`cluster.rs`). A node's links are secured by the
//! member TLS of REPLICATION.TLS, and tick as REPLICATION.TICK_MS says.
//! CLUSTER.CERTIFICATES says which of the others' certificates a node
//! takes (RULES.md D3760), and CLUSTER.RANGE_STORES which ranges a page
//! node keeps apart, each set in its own store (RULES.md D3762). Those that name a node's address or a target are seen as a replica's
//! members are, and CLUSTER.ROLE by everyone (RULES.md D3520).

use turborel::settings::{Definition, Effect, Kind};
use turborel::value::Value;

use super::{MAX_TEXT, addressed, node, whole};

/// \[EXTENSION\] What the node is of the cluster.
pub const ROLE: &str = "CLUSTER.ROLE";
/// \[EXTENSION\] The log nodes, each its number, =, and its address.
pub const LOG_NODES: &str = "CLUSTER.LOG_NODES";
/// \[EXTENSION\] The page nodes, each its address, by commas.
pub const PAGE_NODES: &str = "CLUSTER.PAGE_NODES";
/// \[EXTENSION\] A log node's number among CLUSTER.LOG_NODES.
pub const NODE: &str = "CLUSTER.NODE";
/// \[EXTENSION\] The address a node takes its links at.
pub const LISTEN: &str = "CLUSTER.LISTEN";
/// \[EXTENSION\] The ranges a page node serves, or the one a compute node
/// writes.
pub const RANGES: &str = "CLUSTER.RANGES";
/// \[EXTENSION\] The address a compute node takes its clients at, which
/// its claim tells.
pub const ADDRESS: &str = "CLUSTER.ADDRESS";
/// \[EXTENSION\] The seconds a page node keeps each checkpoint.
pub const KEEP_SECONDS: &str = "CLUSTER.KEEP_SECONDS";
/// \[EXTENSION\] The location of the target a page node keeps its ranges
/// in, or empty for a directory in its own.
pub const STORE: &str = "CLUSTER.STORE";
/// \[EXTENSION\] The milliseconds a compute node waits for most log nodes
/// to answer, a commit's sync among them, before it fails, a commit then
/// in doubt. A log node holds a sync half as long (RULES.md D3102).
pub const LOG_WAIT_MS: &str = "CLUSTER.LOG_WAIT_MS";
/// \[EXTENSION\] Whether a node takes only links whose certificates name
/// their role, and a writer's or follower's its ranges, CLOSED, or also
/// those that name none, OPEN (RULES.md D3760).
pub const CERTIFICATES: &str = "CLUSTER.CERTIFICATES";
/// \[EXTENSION\] The stores a page node keeps some of its ranges in apart
/// from CLUSTER.STORE, each ranges, =, and a target's location, by
/// semicolons (RULES.md D3762).
pub const RANGE_STORES: &str = "CLUSTER.RANGE_STORES";

/// \[EXTENSION\] The values of CLUSTER.CERTIFICATES.
pub const CERTIFICATE_POLICIES: &[&str] = &[CLOSED, OPEN];
/// \[EXTENSION\] Every certificate names its role, and a writer's or
/// follower's its ranges, and the links are secured.
pub const CLOSED: &str = "CLOSED";
/// \[EXTENSION\] A certificate that names no role serves as any, and one
/// that names no range serves every range, and plain links are taken.
pub const OPEN: &str = "OPEN";

/// \[EXTENSION\] The roles of a node.
pub const ROLES: &[&str] = &[NONE, LOG, PAGES, COMPUTE];
/// \[EXTENSION\] No role: the database is its node's alone.
pub const NONE: &str = "NONE";
/// \[EXTENSION\] A log node.
pub const LOG: &str = "LOG";
/// \[EXTENSION\] A page node.
pub const PAGES: &str = "PAGES";
/// \[EXTENSION\] A compute node.
pub const COMPUTE: &str = "COMPUTE";

/// \[DESIGN\] The default of CLUSTER.KEEP_SECONDS, a day.
const DEFAULT_KEEP_SECONDS: usize = 86_400;
/// \[DESIGN\] The default of CLUSTER.LOG_WAIT_MS, ten seconds: a hundred
/// ticks at the default tick, ten view timeouts, so a primary lost and
/// replaced, even twice in a row, leaves no commit in doubt. Past it a
/// commit is in doubt only when most log nodes are gone, and how long a
/// writer may wait for them is the operator's to say.
const DEFAULT_LOG_WAIT_MS: usize = 10_000;

/// The cluster's settings, as `declare_replication` declares them.
pub(super) fn definitions() -> impl Iterator<Item = Definition> {
    nodes().into_iter().chain(pages()).chain([certificates()])
}

/// The setting of which certificates a node takes (RULES.md D3760).
fn certificates() -> Definition {
    node(
        CERTIFICATES,
        Kind::Choice(CERTIFICATE_POLICIES),
        Value::Char(CLOSED.into()),
        "CLOSED, a node takes only links secured by certificates that name the role of the node asking, and a compute node's or follower's its ranges too; OPEN, also those whose certificates name no role or no range, and plain links.",
    )
}

/// The settings of every node of a cluster.
fn nodes() -> [Definition; 8] {
    let text = Kind::Text { max: MAX_TEXT };
    let empty = || Value::Char(String::new().into());
    [
        node(
            ROLE,
            Kind::Choice(ROLES),
            Value::Char(NONE.into()),
            "What this node is of a cluster: NONE, its database its own; LOG, keeping the ranges' logs; PAGES, keeping their pages; COMPUTE, writing one range.",
        ),
        addressed(
            LOG_NODES,
            text.clone(),
            empty(),
            "The log nodes of the cluster, each its number, =, and the host and port it takes links at, by commas, as 1=log1.example.com:7430,2=log2.example.com:7430,3=log3.example.com:7430.",
        ),
        addressed(
            PAGE_NODES,
            text.clone(),
            empty(),
            "The page nodes of the cluster, each the host and port it takes links at, by commas; each serves every range of CLUSTER.RANGES it is given.",
        ),
        node(NODE, Kind::Integer { min: 0, max: i128::from(u32::MAX) }, whole(0), "A log node's number among CLUSTER.LOG_NODES."),
        addressed(
            LISTEN,
            text.clone(),
            empty(),
            "The host and port a log or page node takes links at; empty, a log node's own in CLUSTER.LOG_NODES.",
        ),
        node(
            RANGES,
            text.clone(),
            Value::Char("1".into()),
            "The ranges a page node keeps, by commas, or the one range a compute node writes, each a number from 1.",
        ),
        addressed(
            ADDRESS,
            text,
            empty(),
            "The host and port a compute node takes clients at, which the log nodes tell clients asking for its range's writer.",
        ),
        node(
            LOG_WAIT_MS,
            Kind::Integer { min: 10, max: i128::from(u32::MAX) },
            whole(DEFAULT_LOG_WAIT_MS),
            "The milliseconds a compute node waits for most log nodes to answer before a request fails, a commit then in doubt and never answered as committed; a log node holds a sync half as long.",
        ),
    ]
}

/// The settings of a page node's checkpoints and store.
fn pages() -> [Definition; 3] {
    let empty = || Value::Char(String::new().into());
    [
        node(
            KEEP_SECONDS,
            Kind::Integer { min: 1, max: i128::from(u32::MAX) },
            whole(DEFAULT_KEEP_SECONDS),
            "The seconds a page node keeps each checkpoint of a range, so a compute node opened from one reads its pages for that long; the logs keep the records the oldest needs.",
        ),
        addressed(
            STORE,
            Kind::Text { max: MAX_TEXT },
            empty(),
            "The location of the backup target a page node keeps its ranges' pages in, as a backup's is named; empty, the directory cluster/store in its own.",
        ),
        // Taken as the node runs, by SIGHUP from the file, for each range
        // not yet placed (RULES.md D3763).
        Definition {
            effect: Effect::Statement,
            ..addressed(
                RANGE_STORES,
                Kind::Text { max: MAX_TEXT },
                empty(),
                "The stores a page node keeps some ranges in apart from CLUSTER.STORE, each the ranges by commas, =, and a target's location, by semicolons, as 1,2=dir:/mnt/a; 3=dir:/mnt/b; empty, none. SIGHUP takes it again from the file, for the ranges not yet placed, and a change that would move a range placed is refused and told in the event log.",
            )
        },
    ]
}
