//! The mutations of the ports tests give the members of replica groups
//! (RULES.md R-TEST-9, D3230): a port held on 127.0.0.1 alone, so a
//! member named `localhost` could find ::1 taken.

use super::{Mutation, Package};

/// Mechanisms whose removal must fail the requirements of member ports.
pub const MEMBER_PORTS: [Mutation; 1] = [Mutation {
    name: "member-port-v4-only",
    package: Package::Server,
    breaks: "a member's port is held on 127.0.0.1 alone, so another socket may bind it on ::1 before its member listens",
    file: "support/src/ports.rs",
    original: "        Ok(v6) => Some(vec![v4, v6]),",
    replacement: "        Ok(_) => Some(vec![v4]),",
    integration: &["member_ports::member_ports_are_held_on_both_addresses_until_released"],
    unit: &[],
}];
