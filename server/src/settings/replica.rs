//! \[EXTENSION\] The replica's settings (RULES.md D57), the node's own,
//! apart from those of its links' TLS (`member_tls.rs`), its seeding
//! (`seeding.rs`) and a cluster node's (`cluster.rs`). The group's members
//! and where this node listens name addresses, so their values are seen
//! by the owner and a holder of REPLICATION_ADMIN alone (RULES.md D3520).

use turborel::settings::{Definition, Kind};
use turborel::value::Value;

use super::{
    DEFAULT_RETAIN_BYTES, DEFAULT_TICK_MS, LISTEN, MAX_TEXT, MEMBERS, MIN_TICK_MS, MOST_TICK_MS, REPLICA, RETAIN_BYTES, TICK_MS, addressed,
    node, whole,
};

/// \[EXTENSION\] The replica's settings (RULES.md D57), the node's own. They
/// are read as it starts, before its database is opened. They give its
/// number, the group's members, where it listens, the pace of its ticks,
/// and the log it retains. How the members' frames are secured is in
/// `member_tls.rs`, and how a new member is seeded in `seeding.rs`.
pub fn replication() -> [Definition; 5] {
    let text = Kind::Text { max: MAX_TEXT };
    [
        node(
            REPLICA,
            Kind::Integer { min: 0, max: i128::from(u32::MAX) },
            whole(0),
            "This node's number among the members of its database's replica group. Zero means the database is not replicated.",
        ),
        addressed(
            MEMBERS,
            text.clone(),
            Value::Char(String::new().into()),
            "The members of the replica group, each its number, =, and the host and port its replica takes frames at, by commas, as 1=db1.example.com:7423,2=db2.example.com:7423.",
        ),
        addressed(
            LISTEN,
            text,
            Value::Char(String::new().into()),
            "The host and port this node takes the other members' frames at; empty, those its own member names in REPLICATION.MEMBERS.",
        ),
        node(
            TICK_MS,
            Kind::Integer { min: MIN_TICK_MS, max: MOST_TICK_MS },
            whole(DEFAULT_TICK_MS),
            "The milliseconds between the ticks of the replica's consensus, in which its heartbeats, the timeouts of its view changes and the silence after which a link between members is dropped count.",
        ),
        node(
            RETAIN_BYTES,
            Kind::Integer { min: 0, max: i128::from(i64::MAX) },
            whole(DEFAULT_RETAIN_BYTES),
            "The bytes of the group's log the replica keeps before its database's last checkpoint at least, held to an eighth of its STORAGE.MAX_BYTES under a limit. A backup behind by less catches up from the log, one behind by more from a state transfer of the primary's files.",
        ),
    ]
}
