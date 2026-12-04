//! How the server closes a connection while its client may still be
//! sending (RULES.md D3090). The tests cover a refusal while the client's
//! Hello is in flight, past SERVER.MAX_CONNECTIONS and with the database
//! held REFUSED, a Terminate with requests behind it, and a TLS handshake
//! refused. Each client reads the server's last bytes and then the end, not
//! a reset, which on Windows would lose them, and the server leaves none of
//! the client's bytes unread as it closes. They cover the bounds of the
//! server's drain too.

mod probed;

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::mpsc;
use std::time::Duration;

use turborel::db::Database;
use turborel::value::Value;
use turborel_client::connection::{self, Trust};
use turborel_protocol::{Failure, Request, VERSION};
use turborel_server::settings::MAX_CONNECTIONS;
use turborel_test_support::server::Raw;

use crate::common::{pki, secured, set, start, state};
use probed::Probe;

/// The bytes a client sends behind its first message, more than the
/// server's inbox takes in one read, so most are still in the socket when
/// the server answers.
const TAIL: usize = 32 * 1024;

/// How long a test waits for a client the server must let go. It only
/// turns a hang into a failure (RULES.md R-TEST-5).
const LET_GO: Duration = Duration::from_secs(60);

/// A Hello as X, trusted, and Pings behind it of `TAIL` bytes, in one
/// buffer, as a client that pipelines would write them.
fn hello_and_tail() -> Vec<u8> {
    let mut bytes = Vec::new();
    Request::Hello {
        version: VERSION,
        user: "X".into(),
        mechanism: "trust".into(),
        initial: vec![],
        capabilities: vec![],
        attributes: vec![],
        database: None,
        role: None,
    }
    .encode(&mut bytes);
    pings(&mut bytes);
    bytes
}

/// Pings of `TAIL` bytes at least, put after `bytes`.
fn pings(bytes: &mut Vec<u8>) {
    let behind = bytes.len();
    while bytes.len() - behind < TAIL {
        Request::Ping.encode(bytes);
    }
}

/// The refusal the server at `address` sends a client whose Hello and
/// tail are in flight in one write, read before the end, which is read
/// clean. The client then closes.
fn refused_in_flight(address: SocketAddr) -> Failure {
    let mut raw = Raw(TcpStream::connect(address).unwrap());
    raw.send_bytes(&hello_and_tail());
    raw.refusal()
}

/// Whether the next connection `probe` closed had bytes left unread.
fn left_unread(probe: &Probe) -> bool {
    probe.closed.recv_timeout(LET_GO).unwrap()
}

/// Verifies: [DESIGN] RULES.md D3090, D1452, D2486. A client whose Hello
/// is in flight when the server refuses it reads the Error and then the
/// end, not a reset, and the server closes with none of its bytes unread.
/// Past SERVER.MAX_CONNECTIONS the Error is SQLSTATE 08004, sent before the
/// Hello is read, and with the database held REFUSED it is 08T01, sent once
/// the Hello is read and the Pings behind it are not. A reset would lose
/// the Error on Windows, the client seeing its connection lost (08006).
///
/// Regression test (R-TEST-7). The server closed a connection refused
/// once its Hello was read with the bytes behind it unread, which resets
/// it. Linux gives the client the Error and the end before the reset, so
/// the server's side shows the fix there, and Windows drops the Error, so
/// the SQLSTATE read shows it there.
#[test]
fn a_client_whose_hello_is_in_flight_reads_its_refusal_then_the_end() {
    let db = Database::new();
    let probe = Probe::start(&db);
    set(&db, MAX_CONNECTIONS, 1);
    let held = connection::connect(probe.address, "X", &mut Trust).unwrap();
    assert_eq!(state(&refused_in_flight(probe.address)), ("08004", -919), "past the limit");
    assert!(!left_unread(&probe), "past the limit, the Hello read before the close");
    set(&db, MAX_CONNECTIONS, 2);
    db.set_setting("DATABASE.HOLD", &Value::Char("REFUSED".into())).unwrap();
    assert_eq!(state(&refused_in_flight(probe.address)), ("08T01", -919), "held REFUSED");
    assert!(!left_unread(&probe), "held REFUSED, the Pings read before the close");
    drop(held);
}

/// `last` and Pings behind it, sent in one write by a client of the
/// server at `address` logged in as X.
fn sent_with_tail(address: SocketAddr, last: &Request) -> Raw {
    let mut raw = Raw(TcpStream::connect(address).unwrap());
    raw.hello("X");
    let mut bytes = Vec::new();
    last.encode(&mut bytes);
    pings(&mut bytes);
    raw.send_bytes(&bytes);
    raw
}

/// Verifies: [DESIGN] RULES.md D3090. A client that sends requests behind
/// its Terminate reads the end, not a reset. So does one whose request
/// fails the connection with requests behind it, which reads the Error
/// first (SQLSTATE 08006). The server closes each with none of the
/// client's bytes unread.
///
/// Regression test (R-TEST-7). The server closed with the requests behind
/// unread, which reset the connection.
#[test]
fn requests_behind_the_last_one_are_read_before_the_close() {
    let db = Database::new();
    let probe = Probe::start(&db);
    let mut raw = sent_with_tail(probe.address, &Request::Terminate);
    raw.ended();
    drop(raw);
    assert!(!left_unread(&probe), "behind a Terminate");
    let mut raw = sent_with_tail(probe.address, &Request::Answer(vec![]));
    assert_eq!(state(&raw.refusal()), ("08006", -919), "an Answer out of turn");
    drop(raw);
    assert!(!left_unread(&probe), "behind an Answer out of turn");
}

/// The content type of a TLS record that is an alert, alert(21) [RFC 8446
/// §5.1].
const ALERT: u8 = 21;

/// Verifies: [DESIGN] RULES.md D3090, D26. A client whose TLS handshake
/// the server refuses, with more of it in flight, reads the server's alert
/// and then the end, not a reset, which on Windows would lose the alert.
///
/// Regression test (R-TEST-7). A refused handshake's stream was dropped
/// with the client's bytes unread, which reset the connection.
#[test]
fn a_tls_handshake_refused_is_told_by_its_alert_then_the_end() {
    let pki = pki("closing-tls");
    let db = Database::new();
    secured(&db, &pki, "on");
    let server = start(&db, &[]);
    let mut tcp = TcpStream::connect(server.address).unwrap();
    // A handshake record whose ClientHello is empty, which rustls cannot
    // decode, and zeros behind it.
    let mut bytes = vec![22, 3, 1, 0, 4, 1, 0, 0, 0];
    bytes.resize(bytes.len() + TAIL, 0);
    tcp.write_all(&bytes).unwrap();
    let mut alert = [0_u8; 7];
    tcp.read_exact(&mut alert).unwrap();
    assert_eq!(alert[0], ALERT, "{alert:?}");
    let mut more = [0_u8; 1];
    assert_eq!(tcp.read(&mut more).map_err(|e| e.kind()), Ok(0), "the end, not a reset");
}

/// Writes to `stream` until a write fails, `chunk` bytes at a time, each
/// after `pause`, and says so on `done`.
fn send_without_end(mut stream: TcpStream, (chunk, pause): (usize, Duration), done: &mpsc::Sender<()>) {
    let bytes = vec![0_u8; chunk];
    while stream.write_all(&bytes).is_ok() {
        std::thread::sleep(pause);
    }
    done.send(()).unwrap();
}

/// Verifies: [DESIGN] RULES.md D3090. A refused client that sends without
/// end and never closes cannot hold its connection. One sending as fast
/// as it can is cut off past the drain's bytes, and one sending a byte at a
/// time, never near them, past the drain's time. The server closes on
/// each, and the client's writes fail.
#[test]
fn a_client_sending_without_end_cannot_hold_the_connection() {
    let db = Database::new();
    let server = start(&db, &[(MAX_CONNECTIONS, 1)]);
    let held = server.connect("X");
    let (done, heard) = mpsc::channel();
    for paced in [(64 * 1024, Duration::ZERO), (1, Duration::from_millis(10))] {
        let stream = server.raw().0;
        let done = done.clone();
        std::thread::spawn(move || send_without_end(stream, paced, &done));
        heard.recv_timeout(LET_GO).unwrap_or_else(|_| panic!("held past the bound, {paced:?}"));
    }
    drop(held);
}
