//! \[EXTENSION\] The settings of a node of the cluster's services (RULES.md
//! D3100, D3104). A node is a log node, a page node or a compute node, or
//! none, as CLUSTER.ROLE says. They are the node's own, read as it starts,
//! as a replica's are (`cluster.rs`). A node's links are secured by the
//! member TLS of REPLICATION.TLS, and tick as REPLICATION.TICK_MS says.
//! A page node takes CLUSTER.RANGES, CLUSTER.DROP_RANGES, the seed of a
//! range made new and each range's own keep while it runs, so a change of
//! any holds within a tick (RULES.md D3600, D3602, D3603, D3733).
//! A seed recovers to the end of the archive, or to the point the
//! CLUSTER.SEED_UNTIL settings name (RULES.md D3608).
//! CLUSTER.CERTIFICATES says which of the others' certificates a node
//! takes (RULES.md D3760), and CLUSTER.RANGE_STORES which ranges a page
//! node keeps apart, each set in its own store (RULES.md D3762).
//! Those that name a node's address or a target are seen as a replica's
//! members are, the seed's backup, archive, time and point as
//! ARCHIVE.TARGET is, and CLUSTER.ROLE, CLUSTER.RANGES,
//! CLUSTER.DROP_RANGES and CLUSTER.RANGE_KEEP_SECONDS by everyone
//! (RULES.md D3520).

use turborel::settings::{Definition, Effect, Kind, OFF, SWITCHES, SeenBy};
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
/// \[EXTENSION\] The address a node takes its links at, a compute node's
/// range links (RULES.md D3788).
pub const LISTEN: &str = "CLUSTER.LISTEN";
/// \[EXTENSION\] The ranges a page node serves, or the one a compute node
/// writes.
pub const RANGES: &str = "CLUSTER.RANGES";
/// \[EXTENSION\] The range a session naming no range and no database
/// enters on a compute node or follower, or 0 for the only range
/// CLUSTER.RANGES names (RULES.md D4260).
pub const DEFAULT_RANGE: &str = "CLUSTER.DEFAULT_RANGE";
/// \[EXTENSION\] The address a compute node takes its clients at, which
/// its claim tells.
pub const ADDRESS: &str = "CLUSTER.ADDRESS";
/// \[EXTENSION\] The seconds a page node keeps each checkpoint.
pub const KEEP_SECONDS: &str = "CLUSTER.KEEP_SECONDS";
/// \[EXTENSION\] The location of the target a page node keeps its ranges
/// in, or empty for a directory in its own.
pub const STORE: &str = "CLUSTER.STORE";
/// \[EXTENSION\] The ranges a page node drops, by commas (RULES.md D3603).
pub const DROP_RANGES: &str = "CLUSTER.DROP_RANGES";
/// \[EXTENSION\] The location of the backup target whose newest backup a
/// range a page node makes new is restored from, or empty for none
/// (RULES.md D3600).
pub const SEED_BACKUP: &str = "CLUSTER.SEED_BACKUP";
/// \[EXTENSION\] The location of the archive whose records past the
/// seeding backup a range made new is recovered through, or empty for none
/// (RULES.md D3600).
pub const SEED_ARCHIVE: &str = "CLUSTER.SEED_ARCHIVE";
/// \[EXTENSION\] Whether a follower takes its range's writes once the
/// writer falls silent (RULES.md D3743).
pub const STANDBY: &str = "CLUSTER.STANDBY";
/// \[EXTENSION\] The instant a seed recovers to, as `turboreld --restore
/// --until-time` takes it, or empty for none (RULES.md D3608).
pub const SEED_UNTIL_TIME: &str = "CLUSTER.SEED_UNTIL_TIME";
/// \[EXTENSION\] The log position a seed recovers through, as
/// `--until-lsn` takes it, or 0 for none (RULES.md D3608).
pub const SEED_UNTIL_LSN: &str = "CLUSTER.SEED_UNTIL_LSN";
/// \[EXTENSION\] The restore point a seed recovers to, as
/// `--until-point` takes it, or empty for none (RULES.md D3608).
pub const SEED_UNTIL_POINT: &str = "CLUSTER.SEED_UNTIL_POINT";
/// \[EXTENSION\] The seconds a page node keeps each checkpoint of the
/// ranges it names, each a range, =, and its seconds, by commas, in place
/// of CLUSTER.KEEP_SECONDS for those ranges (RULES.md D3733).
pub const RANGE_KEEP_SECONDS: &str = "CLUSTER.RANGE_KEEP_SECONDS";
/// \[EXTENSION\] The milliseconds a compute node waits for most log nodes
/// to answer, a commit's sync among them, before it fails, a commit then
/// in doubt. A log node holds a sync half as long (RULES.md D3102).
pub const LOG_WAIT_MS: &str = "CLUSTER.LOG_WAIT_MS";
/// \[EXTENSION\] The bytes of records a node asks the log nodes for in one
/// read, and a seed appends in one request (RULES.md D3922).
pub const REQUEST_BYTES: &str = "CLUSTER.REQUEST_BYTES";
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
pub const ROLES: &[&str] = &[NONE, LOG, PAGES, COMPUTE, FOLLOWER];
/// \[EXTENSION\] No role: the database is its node's alone.
pub const NONE: &str = "NONE";
/// \[EXTENSION\] A log node.
pub const LOG: &str = "LOG";
/// \[EXTENSION\] A page node.
pub const PAGES: &str = "PAGES";
/// \[EXTENSION\] A compute node.
pub const COMPUTE: &str = "COMPUTE";
/// \[EXTENSION\] A follower, serving one range's reads (RULES.md D3606).
pub const FOLLOWER: &str = "FOLLOWER";

/// \[DESIGN\] The default of CLUSTER.KEEP_SECONDS, a day (RULES.md
/// D3928). A range is copied as of any point its checkpoints kept reach
/// back to, so the keep is how far back a mistake can be undone by a copy.
/// A day reaches back past a whole working day and night, so a mistake
/// found the next working day is still within it. Longer keeps hold more
/// of the store, and are the operator's to set.
const DEFAULT_KEEP_SECONDS: usize = 86_400;
/// \[DESIGN\] The default of CLUSTER.LOG_WAIT_MS, ten seconds: a hundred
/// ticks at the default tick, ten view timeouts, so a primary lost and
/// replaced, even twice in a row, leaves no commit in doubt. Past it a
/// commit is in doubt only when most log nodes are gone, and how long a
/// writer may wait for them is the operator's to say.
const DEFAULT_LOG_WAIT_MS: usize = 10_000;

/// \[DESIGN\] The default of CLUSTER.REQUEST_BYTES (RULES.md D3922). A
/// node catching up asks for one request's records, waits for them, and
/// asks again, so each request costs a round trip besides its bytes. A
/// share `b / (b + r * t)` of the link is then used, for requests of `b`
/// bytes over a link of rate `r` and round trip `t`. The sweep of the
/// catch-up benchmark (`server/examples/catchup`) chose 8 MiB, the size
/// that read fastest over links within a building. Past it an answer
/// gathered and copied whole costs more than the round trips it saves,
/// and a node far from its log nodes is given more.
pub const DEFAULT_REQUEST_BYTES: u32 = 8 << 20;
/// \[DESIGN\] The fewest CLUSTER.REQUEST_BYTES, a record's worth, as a
/// read gives one record at least however few bytes it asks for.
const LEAST_REQUEST_BYTES: i128 = 1;
/// \[DESIGN\] The most CLUSTER.REQUEST_BYTES, a gibibyte, a quarter of
/// the longest message a link carries (`MAX_MESSAGE`), so an answer
/// holding one record past what was asked still crosses.
const MOST_REQUEST_BYTES: i128 = 1 << 30;

/// The cluster's settings, as `declare_replication` declares them.
pub(super) fn definitions() -> impl Iterator<Item = Definition> {
    nodes()
        .into_iter()
        .chain([requests(), default_range()])
        .chain(pages())
        .chain(live())
        .chain(until())
        .chain(followers())
        .chain([certificates()])
}

/// The setting of the range a session naming none enters, taken while
/// the node runs, as each Hello reads it (RULES.md D4260).
fn default_range() -> Definition {
    Definition {
        effect: Effect::Statement,
        ..node(
            DEFAULT_RANGE,
            Kind::Integer { min: 0, max: i128::from(i64::MAX) },
            whole(0),
            "The range a session naming no range and no database enters on a compute node or follower, its database RANGE_ and its number; 0, the only range CLUSTER.RANGES names, and with several such a session is refused with SQLSTATE 08T05, naming the ranges. Database settings given at start reach the default range too, and the node's own database is entered by naming the database NODE.",
        )
    }
}

/// A node's setting a page node takes while it runs, at once.
fn live_node(name: &str, default: Value, doc: &str) -> Definition {
    Definition { effect: Effect::Statement, ..node(name, Kind::Text { max: MAX_TEXT }, default, doc) }
}

/// A live setting that names where a range's seed is restored from, so
/// its value is seen by the owner and a holder of BACKUP alone, as
/// ARCHIVE.TARGET's is (RULES.md D3520).
fn seed_target(name: &str, default: Value, doc: &str) -> Definition {
    Definition { seen_by: SeenBy::Backup, ..live_node(name, default, doc) }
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

/// The settings of a follower's own (RULES.md D3743).
fn followers() -> [Definition; 1] {
    [node(
        STANDBY,
        Kind::Choice(SWITCHES),
        Value::Char(OFF.into()),
        "Whether a follower takes its range's writes once the log nodes have not heard the writer for twice their view timeout, ON, fencing that writer and going on from what it replayed, or serves reads alone, OFF.",
    )]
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
            "What this node is of a cluster: NONE, its database its own; LOG, keeping the ranges' logs; PAGES, keeping their pages; COMPUTE, writing the ranges it is given; FOLLOWER, serving their reads.",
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
            "The host and port a log or page node takes links at, a compute node its range links, or a follower a part's links of its writer's queries; empty, a log node's own in CLUSTER.LOG_NODES, no range links, and a follower takes no part.",
        ),
        live_node(
            RANGES,
            Value::Char("1".into()),
            "The ranges a page node keeps, a compute node writes or a follower serves, by commas, each a number from 1, taken while it runs; each range of a compute node or follower is a database of its own, RANGE_ and its number.",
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
            "The milliseconds a compute node waits for most log nodes to answer before a request fails, a commit then in doubt and never answered as committed; a log node holds a sync half as long, and every node waits as long for another to answer as it starts or copies a range.",
        ),
    ]
}

/// The setting of the bytes a node asks the log nodes for in one request
/// (RULES.md D3922).
fn requests() -> Definition {
    node(
        REQUEST_BYTES,
        Kind::Integer { min: LEAST_REQUEST_BYTES, max: MOST_REQUEST_BYTES },
        whole(usize::try_from(DEFAULT_REQUEST_BYTES).unwrap_or(usize::MAX)),
        "The bytes of records a page node, compute node or follower asks the log nodes for in one read as it catches up or replays, and a seed appends in one request; each request costs a round trip, so a link with a longer one wants more.",
    )
}

/// The settings a page node takes while it runs: the ranges it drops,
/// the seed of a range it makes new, and each range's own keep.
fn live() -> [Definition; 4] {
    let empty = || Value::Char(String::new().into());
    [
        live_node(
            RANGE_KEEP_SECONDS,
            empty(),
            "The seconds a page node keeps each checkpoint of a range it names, each a range, =, and its seconds from 1, by commas, as 2=3600,5=604800, in place of CLUSTER.KEEP_SECONDS for that range; taken while it runs.",
        ),
        live_node(
            DROP_RANGES,
            empty(),
            "The ranges a page node drops, by commas, each a number from 1. It stops keeping each, removes its pages and their directories from its store and its log from every log node, and then gives the setting its default. A start whose value names only ranges dropped before gives it its default too, and the value --set or the configuration file gave stays there, done. One CLUSTER.RANGES names too is refused.",
        ),
        seed_target(
            SEED_BACKUP,
            empty(),
            "The location of the backup target whose newest backup each range a page node makes new is restored from, as a backup's is named; empty, a range is made empty.",
        ),
        seed_target(
            SEED_ARCHIVE,
            empty(),
            "The location of the archive whose records past the seeding backup a range made new is recovered through, to their end; empty, the backup alone.",
        ),
    ]
}

/// The settings that stop a seed short of the archive's end, as
/// `turboreld --restore` stops (RULES.md D3608). A time and a point are
/// seen as the seed's target is, by those who may back up.
fn until() -> [Definition; 3] {
    let empty = || Value::Char(String::new().into());
    [
        seed_target(
            SEED_UNTIL_TIME,
            empty(),
            "The instant, YYYY-MM-DD HH:MM:SS of UTC unless it writes its zone, a range a page node seeds is recovered to, as turboreld --restore --until-time; it needs CLUSTER.SEED_ARCHIVE; empty, to the end.",
        ),
        Definition {
            effect: Effect::Statement,
            ..node(
                SEED_UNTIL_LSN,
                Kind::Integer { min: 0, max: i128::from(i64::MAX) },
                whole(0),
                "The log position a range a page node seeds is recovered through, as turboreld --restore --until-lsn; 0, to the end.",
            )
        },
        seed_target(
            SEED_UNTIL_POINT,
            empty(),
            "The restore point a range a page node seeds is recovered to, as turboreld --restore --until-point; it needs CLUSTER.SEED_ARCHIVE; empty, to the end.",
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
