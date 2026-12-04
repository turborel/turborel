//! The mutations of how the server ends a connection (RULES.md R-TEST-9,
//! D3090). Its side is shut down after its last reply, and what the client
//! still sends is read until it closes or the bound, so the close resets
//! nothing. A refusal before Hello and a refused TLS handshake end so too.

use super::super::{Mutation, Package};

/// Where the server ends a connection.
const ENDING: &str = "server/src/transport/ending.rs";
/// The test of a refusal while the client's Hello is in flight.
const IN_FLIGHT: &str = "closing::a_client_whose_hello_is_in_flight_reads_its_refusal_then_the_end";

/// Each mechanism taken away, which its test must then fail.
pub const CONNECTION_ENDS: [Mutation; 4] = [
    Mutation {
        name: "close-not-drained",
        package: Package::Server,
        breaks: "a connection closed with the client's bytes unread, which resets it and on Windows loses the last reply",
        file: ENDING,
        original: "        if transport.half_closes() {",
        replacement: "        if false && transport.half_closes() {",
        integration: &[IN_FLIGHT, "closing::requests_behind_the_last_one_are_read_before_the_close"],
        unit: &[],
    },
    Mutation {
        name: "drain-past-its-bytes",
        package: Package::Server,
        breaks: "a client that sends without end read past the drain's bytes, holding the connection",
        file: ENDING,
        original: "    while taken < most {",
        replacement: "    while taken < most.saturating_mul(2) {",
        integration: &[],
        unit: &["transport::ending::tests::the_drain_takes_what_the_client_sends_until_it_closes_or_the_bound"],
    },
    Mutation {
        name: "refusal-not-ended",
        package: Package::Server,
        breaks: "a refusal before Hello dropped once written, its stream reset with no end sent and the Hello unread",
        file: "server/src/native.rs",
        original: "            wire.close_with(&why).await;",
        replacement: "            let _ = wire.send_now(&turborel_protocol::Reply::Error(turborel_protocol::Failure::from(&why))).await;",
        integration: &[IN_FLIGHT],
        unit: &[],
    },
    Mutation {
        name: "tls-refusal-dropped",
        package: Package::Server,
        breaks: "a refused TLS handshake's stream dropped with the client's bytes unread, its alert lost to the reset on Windows",
        file: "server/src/server.rs",
        original: "                crate::transport::ending::end(&mut *transport).await;",
        replacement: "                let _ = &mut transport;",
        integration: &["closing::a_tls_handshake_refused_is_told_by_its_alert_then_the_end"],
        unit: &[],
    },
];
