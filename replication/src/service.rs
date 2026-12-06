//! \[EXTENSION\] The log service (RULES.md D3100 to D3102). A database's
//! log is kept by a group of log nodes apart from the node that writes it,
//! so the writer keeps no state of its own. Each group is a group of
//! Viewstamped Replication, as a replicated database's is (RULES.md D57),
//! whose members hold the log and no database (`relay.rs`). Its writer is
//! a client, which claims the log, fencing every earlier writer, and
//! appends its records. A page node reads the committed records and tells
//! the floor below which they may go.
//!
//! The messages between a client and a node are this module's (`wire.rs`),
//! with no I/O, so a simulator carries them as the server's links do. A
//! node holds each group's member (`member.rs`), which answers them.

mod member;
mod relay;
mod wire;

pub use member::{LogMember, MemberFiles, VIEW_ENDED, group_dir};
pub use relay::{CLAIM, DATA, FLOOR, RELAY_FILE, Relay, RelayState, Taken, Wrapped, claim, data, floor, not_serving, unwrap};
pub use wire::{Answer, Copied, CopyPoint, Pinned, Refusal, Request, Status};
