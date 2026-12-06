//! \[EXTENSION\] The replica's settings (RULES.md D57), the node's own,
//! apart from those of its links' TLS (`member_tls.rs`), its seeding
//! (`seeding.rs`) and a cluster node's (`cluster.rs`). The group's members
//! and where this node listens name addresses, so their values are seen
//! by the owner and a holder of REPLICATION_ADMIN alone (RULES.md D3520).

use turborel::settings::{Definition, Kind};
use turborel::value::Value;

use super::{
    DEFAULT_RETAIN_BYTES, DEFAULT_TICK_MS, LINK_BYTES, LISTEN, MAX_TEXT, MEMBERS, MIN_TICK_MS, MOST_LINK_BYTES, MOST_TICK_MS, REPLICA,
    RETAIN_BYTES, TICK_MS, addressed, node, whole,
};

/// \[EXTENSION\] The replica's settings (RULES.md D57), the node's own. They
/// are read as it starts, before its database is opened. They give its
/// number, the group's members, where it listens, the pace of its ticks,
/// the log it retains, and the bytes a link holds waiting. How the
/// members' frames are secured is in `member_tls.rs`, and how a new member
/// is seeded in `seeding.rs`.
pub fn replication() -> [Definition; 6] {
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
        node(
            LINK_BYTES,
            Kind::Integer { min: 0, max: MOST_LINK_BYTES },
            whole(0),
            "The bytes each link between members, or between a cluster's nodes, holds of frames waiting to be sent that no newer frame replaces, past which one is dropped and sent again at the next heartbeat; the bytes a part's link holds of a message read in pieces; and, for each other member, the bytes of the inbox before a frame arrived replaces the older of its kind. Zero, what a gigabit link carries between two heartbeats, 25000000 at the default REPLICATION.TICK_MS.",
        ),
    ]
}
