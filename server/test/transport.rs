//! The transport under the protocol, against a real server (RULES.md D42,
//! D230 to D235). The tests cover requests pipelined and their replies,
//! over TCP and over TLS read by the worker itself. They cover a client
//! half closed, TLS's key updates and close_notify, and a slow or idle
//! client over TLS. They cover a server stopping with replies in flight.

use std::io::{BufReader, ErrorKind, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::Arc;

use rustls::pki_types::ServerName;
use rustls::{ClientConnection, StreamOwned};
use turborel::db::Database;
use turborel_client::connection::{self, Trust};
use turborel_client::tls;
use turborel_protocol::compress::{COMPRESSED, decompress};
use turborel_protocol::{Completed, HEADER, Reply, Request, VERSION, header};
use turborel_server::settings::{BATCH_BYTES, COMPRESSION_MIN_BYTES, DEFAULT_SHUTDOWN_TIMEOUT_MS, IDLE_TIMEOUT_MS, MAX_CONNECTIONS};

use crate::common::{Pki, Running, pki, rows, secured, start, until, waiting_on};

/// A stream to a server, in the clear or over TLS, spoken to by hand.
struct Hand<S: Read + Write> {
    stream: BufReader<S>,
    /// The compressed replies read.
    compressed: usize,
}

type Tls = StreamOwned<ClientConnection, TcpStream>;

impl<S: Read + Write> Hand<S> {
    /// `stream`, logged in as X, trusted.
    fn hello(stream: S) -> Hand<S> {
        Hand::asking(stream, vec![])
    }

    /// `stream`, logged in as X, trusted, asking `capabilities`.
    fn asking(stream: S, capabilities: Vec<String>) -> Hand<S> {
        let mut hand = Hand { stream: BufReader::new(stream), compressed: 0 };
        let hello = Request::Hello {
            version: VERSION,
            user: "X".into(),
            mechanism: "trust".into(),
            initial: vec![],
            capabilities,
            attributes: Vec::new(),
            database: None,
            role: None,
        };
        hand.send(&[hello]);
        assert!(matches!(hand.receive(), Some(Reply::Ready { .. })));
        hand
    }

    /// Sends `requests` in one write.
    fn send(&mut self, requests: &[Request]) {
        let mut bytes = Vec::new();
        for request in requests {
            request.encode(&mut bytes);
        }
        let stream = self.stream.get_mut();
        stream.write_all(&bytes).unwrap();
        stream.flush().unwrap();
    }

    /// The next reply, or none once the server has closed. A read past
    /// the stream's timeout, where one is set, fails the test.
    fn receive(&mut self) -> Option<Reply> {
        let mut head = [0_u8; HEADER];
        if let Err(e) = self.stream.read_exact(&mut head) {
            assert!(!matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut), "no reply within the bound: {e}");
            return None;
        }
        let (kind, length) = header(head, u32::MAX).unwrap();
        let mut body = vec![0_u8; length];
        self.stream.read_exact(&mut body).unwrap();
        if kind != COMPRESSED {
            return Some(Reply::decode(kind, &body).unwrap());
        }
        self.compressed = self.compressed.saturating_add(1);
        let (inner, inflated) = decompress(&body, u32::MAX).unwrap();
        Some(Reply::decode(inner, &inflated).unwrap())
    }

    /// The rows of a query's replies, as text, to its Complete.
    fn rows(&mut self) -> Vec<String> {
        assert!(matches!(self.receive(), Some(Reply::Description(_))));
        let mut found = Vec::new();
        loop {
            match self.receive().unwrap() {
                Reply::Rows(rows) => found.extend(rows.iter().map(|r| r[0].to_string())),
                Reply::Complete(_) => return found,
                other @ (Reply::Challenge(_)
                | Reply::Ready { .. }
                | Reply::Prepared { .. }
                | Reply::Description(_)
                | Reply::Suspended
                | Reply::Error(_)
                | Reply::Lob(_)
                | Reply::Notice(_)
                | Reply::Status { .. }
                | Reply::Pong
                | Reply::Debug(_)
                | Reply::Event(_)) => panic!("{other:?}"),
            }
        }
    }
}

/// A TLS stream to `server`, trusting `pki`'s authority.
fn tls_to(server: &Running, pki: &Pki) -> Tls {
    let config = tls::trusting(&pki.authority).unwrap();
    let tcp = TcpStream::connect(server.address).unwrap();
    tcp.set_nodelay(true).unwrap();
    StreamOwned::new(ClientConnection::new(Arc::clone(&config), ServerName::try_from("localhost").unwrap()).unwrap(), tcp)
}

/// A database whose table X.T holds `n` rows, K from 0.
fn numbered(n: usize) -> Database {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER NOT NULL, S CHARACTER VARYING(1000))").unwrap();
    let filling = db.session("X");
    let insert = filling.prepare("INSERT INTO T VALUES (?, ?)").unwrap();
    for k in 0..n {
        let values = [
            turborel::value::Value::Exact(turborel::value::Decimal::new(k as i128, 0)),
            turborel::value::Value::Char("s".repeat(500).into()),
        ];
        filling.execute_prepared(&insert, &values).unwrap();
    }
    filling.commit().unwrap();
    db
}

/// The query of row `k` alone.
fn row(k: usize) -> Request {
    Request::Query { sql: format!("SELECT K FROM T WHERE K = {k}"), ends: true, attributes: Vec::new(), multi: false }
}

/// Sends a hundred queries in one write and checks each is answered, in
/// order.
fn pipelined<S: Read + Write>(hand: &mut Hand<S>) {
    hand.send(&(0..100).map(row).collect::<Vec<_>>());
    for k in 0..100 {
        assert_eq!(hand.rows(), [k.to_string()], "answered in order");
    }
}

/// Verifies: [DESIGN] RULES.md D45, D231. Requests a client pipelines are
/// each answered, in order, their replies sent together, in the clear and
/// over TLS. A pipeline whose replies pass SERVER.BATCH_BYTES is answered
/// whole too, a batch at a time.
#[test]
fn pipelined_requests_are_answered_in_order() {
    let pki = pki("transport-pipelined");
    let db = numbered(200);
    secured(&db, &pki, "ON");
    let server = start(&db, &[]);
    pipelined(&mut Hand::hello(TcpStream::connect(server.address).unwrap()));
    pipelined(&mut Hand::hello(tls_to(&server, &pki)));
    crate::common::set(&db, BATCH_BYTES, 1);
    pipelined(&mut Hand::hello(TcpStream::connect(server.address).unwrap()));
}

/// Verifies: [DESIGN] RULES.md D230. Over TLS, the worker reads and writes
/// the session itself. A request longer than a TLS record is read whole, a
/// result longer than the sockets hold is sent whole, and a key update
/// the client asks for amid requests is answered, the requests after it
/// read under the new keys.
#[test]
fn over_tls_the_worker_reads_and_writes_the_session_itself() {
    let pki = pki("transport-tls-direct");
    let db = numbered(4000);
    secured(&db, &pki, "REQUIRED");
    let server = start(&db, &[]);
    let mut hand = Hand::hello(tls_to(&server, &pki));
    let long = format!("SELECT K FROM T WHERE K = 7 -- {}\n", "a comment ".repeat(5_000));
    hand.send(&[Request::Query { sql: long, ends: true, attributes: Vec::new(), multi: false }]);
    assert_eq!(hand.rows(), ["7"], "a request of many records");
    hand.send(&[Request::Query { sql: "SELECT K, S FROM T".into(), ends: true, attributes: Vec::new(), multi: false }]);
    assert_eq!(hand.rows().len(), 4000, "two megabytes of rows");
    hand.stream.get_mut().conn.refresh_traffic_keys().unwrap();
    pipelined(&mut hand);
    hand.send(&[Request::Terminate]);
    let mut rest = Vec::new();
    hand.stream.read_to_end(&mut rest).unwrap();
    assert!(rest.is_empty(), "closed by close_notify, nothing after");
}

/// Verifies: [DESIGN] RULES.md D42, D234, D335. A client that closes its
/// side after its requests hears every reply, however long a loaded
/// machine runs them, as each has a request sent ahead of it. The last,
/// with none, may be canceled as its client gone, so its reply is not
/// asked. Then the connection closes. It did not terminate its session,
/// which is rolled back [ISO/IEC 9075:1992 §20.1 GR2a].
#[test]
fn a_half_closed_client_hears_every_reply() {
    let db = numbered(10);
    let server = start(&db, &[]);
    let tcp = TcpStream::connect(server.address).unwrap();
    let mut hand = Hand::hello(tcp.try_clone().unwrap());
    let mut requests = vec![Request::Query { sql: "DELETE FROM T".into(), ends: false, attributes: Vec::new(), multi: false }];
    requests.extend((0..5).map(|k| Request::Query {
        sql: format!("SELECT K FROM T WHERE K = {k}"),
        ends: false,
        attributes: Vec::new(),
        multi: false,
    }));
    requests.push(Request::Query { sql: "VALUES 1".into(), ends: false, attributes: Vec::new(), multi: false });
    hand.send(&requests);
    tcp.shutdown(Shutdown::Write).unwrap();
    assert!(matches!(hand.receive(), Some(Reply::Complete(Completed { sqlcode: 0, .. }))));
    for _ in 0..5 {
        assert!(hand.rows().is_empty(), "deleted in its transaction");
    }
    // The last request's replies or its cancel come, and then the
    // connection closes.
    while hand.receive().is_some() {}
    let mut c = server.connect("X");
    assert_eq!(rows(&c.query("SELECT COUNT(*) FROM T").unwrap()), ["10"], "rolled back");
}

/// Verifies: [DESIGN] RULES.md D234, D335. A request that runs longer
/// than the watch on its client waits to look, with a request sent ahead
/// of it in the connection's inbox, is answered though its client shut its
/// side after both. The end of the stream with requests held tells the
/// client is not gone. Regression test (R-TEST-7). The watch took the end
/// of the stream for the client gone once the inbox, not the socket, held
/// what was sent ahead, and canceled what ran.
#[test]
fn a_half_closed_clients_long_request_runs_to_its_end() {
    let db = numbered(1);
    let server = start(&db, &[]);
    let tcp = TcpStream::connect(server.address).unwrap();
    let mut hand = Hand::hello(tcp.try_clone().unwrap());
    let long = "WITH RECURSIVE N (I) AS (VALUES (CAST(1 AS INTEGER)) UNION ALL SELECT I + 1 FROM N WHERE I < 50000) SELECT COUNT(*) FROM N";
    let query = |sql: &str| Request::Query { sql: sql.into(), ends: false, attributes: Vec::new(), multi: false };
    hand.send(&[query(long), query("VALUES 1")]);
    tcp.shutdown(Shutdown::Write).unwrap();
    let described = hand.receive();
    assert!(matches!(described, Some(Reply::Description(_))), "run to its end, not canceled: {described:?}");
    assert!(matches!(hand.receive(), Some(Reply::Rows(_))), "its count");
    while hand.receive().is_some() {}
}

/// Verifies: [DESIGN] RULES.md D230, D234. A TLS client whose socket
/// closes without close_notify is lost, never taken to have ended. Its
/// session is rolled back, as a connection lost [ISO/IEC 9075:1992 §20.1
/// GR2a]. One that ends with close_notify hears the server's.
#[test]
fn a_tls_client_closed_without_close_notify_is_lost() {
    let pki = pki("transport-close-notify");
    let db = numbered(10);
    secured(&db, &pki, "REQUIRED");
    let server = start(&db, &[(MAX_CONNECTIONS, 1)]);
    let mut hand = Hand::hello(tls_to(&server, &pki));
    hand.send(&[Request::Query { sql: "DELETE FROM T".into(), ends: false, attributes: Vec::new(), multi: false }]);
    assert!(matches!(hand.receive(), Some(Reply::Complete(Completed { sqlcode: 0, .. }))));
    hand.stream.get_mut().sock.shutdown(Shutdown::Both).unwrap();
    drop(hand);
    let config = tls::trusting(&pki.authority).unwrap();
    let again = (0..10_000).find_map(|_| {
        std::thread::yield_now();
        tls::connect(server.address, ("localhost", &config), "X", &mut Trust).ok()
    });
    let mut c = again.expect("its place freed");
    assert_eq!(rows(&c.query("SELECT COUNT(*) FROM T").unwrap()), ["10"], "rolled back");
    c.terminate().unwrap();
}

/// Verifies: [DESIGN] RULES.md D42, D234. Over TLS, a client that stops
/// taking its rows, or sends nothing, for SERVER.IDLE_TIMEOUT_MS is let
/// go. Its worker is freed, its session rolled back and its place freed.
#[test]
fn a_slow_or_idle_tls_client_is_let_go() {
    let pki = pki("transport-tls-slow");
    let db = numbered(4000);
    secured(&db, &pki, "REQUIRED");
    let server = start(&db, &[(MAX_CONNECTIONS, 1), (BATCH_BYTES, 1), (IDLE_TIMEOUT_MS, 100)]);
    let mut slow = Hand::hello(tls_to(&server, &pki));
    slow.send(&[Request::Query { sql: "DELETE FROM T WHERE K = 0".into(), ends: false, attributes: Vec::new(), multi: false }]);
    assert!(matches!(slow.receive(), Some(Reply::Complete(Completed { sqlcode: 0, .. }))));
    slow.send(&[Request::Query { sql: "SELECT K, S FROM T".into(), ends: false, attributes: Vec::new(), multi: false }]);
    let config = tls::trusting(&pki.authority).unwrap();
    let reconnect = || {
        (0..1_000).find_map(|_| {
            std::thread::sleep(std::time::Duration::from_millis(10));
            tls::connect(server.address, ("localhost", &config), "X", &mut Trust).ok()
        })
    };
    let mut c = reconnect().expect("the slow client let go");
    assert_eq!(rows(&c.query("SELECT COUNT(*) FROM T").unwrap()), ["4000"], "rolled back");
    drop(slow);
    let mut idle = c;
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(idle.query("SELECT COUNT(*) FROM T").is_err(), "the idle client let go");
    reconnect().expect("its place freed");
}

/// How long a stopping server may take to answer or close a connection,
/// and to stop. Past SERVER.SHUTDOWN_TIMEOUT_MS, at its default here, it
/// hurries, cancels every statement and closes every connection, so twice
/// that is ample. The bound only turns a hang into a failure (RULES.md
/// R-TEST-5).
const STOPPED_WITHIN: std::time::Duration = std::time::Duration::from_millis(2 * DEFAULT_SHUTDOWN_TIMEOUT_MS as u64);

/// Verifies: [DESIGN] RULES.md D42, D235. A server told to stop finishes
/// the request it runs and sends its replies whole before it closes the
/// connection. A request pipelined behind it is not run, the client told
/// the server stops.
///
/// Regression test (R-TEST-7). The test waited for SERVER's WORKERS_BUSY
/// to show the update, but a statement waiting for a lock gives its worker
/// up (RULES.md D3832), so it showed busy only for the moment before the
/// wait began. A look that missed that moment looked again forever, and
/// the test hung. It now waits for the update shown waiting on LOCK, which
/// lasts the whole wait, and each wait of its own is bounded.
#[test]
fn a_server_stopping_sends_the_replies_in_flight() {
    let db = numbered(10);
    db.create_user("OWN", b"").unwrap();
    db.set_owner("OWN").unwrap();
    let server = start(&db, &[]);
    let holder = db.session("X");
    holder.run("UPDATE T SET S = 'held' WHERE K = 1").unwrap();
    let tcp = TcpStream::connect(server.address).unwrap();
    tcp.set_read_timeout(Some(STOPPED_WITHIN)).unwrap();
    let mut hand = Hand::hello(tcp);
    hand.send(&[
        Request::Query { sql: "UPDATE T SET S = 'mine' WHERE K = 1".into(), ends: true, attributes: Vec::new(), multi: false },
        row(2),
    ]);
    // The update is in flight, waiting on the lock, before the stop.
    assert!(until(|| waiting_on(&db, "OWN", "LOCK") == "1"), "the update waits on the lock");
    let address = server.address;
    let (stopped, heard) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        server.stop();
        stopped.send(()).unwrap();
    });
    assert!(until(|| connection::connect(address, "X", &mut Trust).is_err()), "the server takes no more connections");
    holder.commit().unwrap();
    assert!(matches!(hand.receive(), Some(Reply::Complete(Completed { sqlcode: 0, .. }))), "the update in flight answered");
    let Some(Reply::Error(told)) = hand.receive() else { panic!("told") };
    assert!(told.message.contains("stopping"), "{told:?}");
    assert!(hand.receive().is_none(), "closed");
    heard.recv_timeout(STOPPED_WITHIN).expect("the server stopped");
    let session = db.session("X");
    let mut cursor = session.open_cursor("SELECT S FROM T WHERE K = 1").unwrap();
    assert_eq!(cursor.fetch().unwrap().unwrap()[0].to_string(), "mine", "committed");
}

/// Verifies: [DESIGN] RULES.md D232, D235. A server told to stop a second
/// time hurries, and lets go a client that takes none of its rows, the
/// worker waiting on it in the write stopping, though SERVER.IDLE_TIMEOUT_MS
/// is 0, no limit. The client is closed, its session rolled back.
#[test]
fn a_hurried_server_lets_go_a_client_taking_no_rows() {
    use turborel_server::native::Native;
    use turborel_server::server::{Protocol, Server};
    use turborel_server::settings::{PORT, SHUTDOWN_TIMEOUT_MS};
    let db = numbered(4000);
    let mut server = Server::new(db.clone()).unwrap();
    for (name, n) in [(PORT, 0), (SHUTDOWN_TIMEOUT_MS, 0), (IDLE_TIMEOUT_MS, 0), (BATCH_BYTES, 1)] {
        crate::common::set(&db, name, n);
    }
    server.add_authenticator(Arc::new(turborel_server::auth::Trust)).unwrap();
    let runtime = turborel_server::runtime::runtime(Some(1)).unwrap();
    let native: Arc<dyn Protocol> = Arc::new(Native);
    let endpoints = runtime.block_on(turborel_server::listening::bind(&db, &native)).unwrap();
    let address: std::net::SocketAddr = endpoints[0].listener.address().parse().unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let (hurry, hurried) = tokio::sync::oneshot::channel::<()>();
    let serving = runtime.spawn(server.serve_until(endpoints, async { drop(stopped.await) }, async { drop(hurried.await) }));
    let mut slow = Hand::hello(TcpStream::connect(address).unwrap());
    slow.send(&[Request::Query { sql: "DELETE FROM T WHERE K = 0".into(), ends: false, attributes: Vec::new(), multi: false }]);
    assert!(matches!(slow.receive(), Some(Reply::Complete(Completed { sqlcode: 0, .. }))));
    slow.send(&[Request::Query { sql: "SELECT K, S FROM T".into(), ends: false, attributes: Vec::new(), multi: false }]);
    assert!(matches!(slow.receive(), Some(Reply::Description(_))), "its rows begun, then not taken");
    stop.send(()).unwrap();
    hurry.send(()).unwrap();
    runtime.block_on(serving).unwrap();
    drop(slow);
    let session = db.session("X");
    let mut cursor = session.open_cursor("SELECT COUNT(*) FROM T").unwrap();
    assert_eq!(cursor.fetch().unwrap().unwrap()[0].to_string(), "4000", "rolled back");
}

/// Verifies: [DESIGN] RULES.md D196, D231. A client granted compression
/// that pipelines its requests is answered in order, each reply long
/// enough compressed on its own, though the replies share a write.
#[test]
fn pipelined_replies_granted_compression_come_in_order() {
    let db = numbered(10);
    let server = start(&db, &[(COMPRESSION_MIN_BYTES, 64)]);
    let tcp = TcpStream::connect(server.address).unwrap();
    let mut hand = Hand::asking(tcp, vec![turborel_protocol::capability::COMPRESSION.into()]);
    let requests: Vec<Request> = (0..10)
        .map(|k| Request::Query { sql: format!("SELECT S, K FROM T WHERE K = {k}"), ends: true, attributes: Vec::new(), multi: false })
        .collect();
    hand.send(&requests);
    for k in 0..10 {
        assert!(matches!(hand.receive(), Some(Reply::Description(_))));
        let Some(Reply::Rows(rows)) = hand.receive() else { panic!("rows") };
        assert_eq!(rows[0][1].to_string(), k.to_string(), "in order");
        assert!(matches!(hand.receive(), Some(Reply::Complete(Completed { sqlcode: 0, .. }))));
    }
    assert!(hand.compressed >= 10, "each row of 500 characters compressed: {}", hand.compressed);
}

/// The replies up to and including the first `last` says ends them, and
/// how many of them were Statuses.
fn statuses_until<S: Read + Write>(hand: &mut Hand<S>, last: fn(&Reply) -> bool) -> usize {
    let mut statuses = 0_usize;
    loop {
        let reply = hand.receive().expect("a reply");
        statuses = statuses.saturating_add(usize::from(matches!(reply, Reply::Status { .. })));
        if last(&reply) {
            return statuses;
        }
    }
}

/// Verifies: [DESIGN] RULES.md D190. With `status`, a login tells each of
/// the session's settings once, and a statement after it tells only those
/// it changed. Regression test (R-TEST-7). The login's Statuses were not
/// held as told, so the first statement sent five of them again.
#[test]
fn a_statement_after_a_login_tells_only_what_it_changed() {
    let db = Database::new();
    let server = start(&db, &[]);
    let mut hand = Hand { stream: BufReader::new(TcpStream::connect(server.address).unwrap()), compressed: 0 };
    let capabilities = vec!["status".to_owned()];
    let hello = Request::Hello {
        version: VERSION,
        user: "X".into(),
        mechanism: "trust".into(),
        initial: vec![],
        capabilities,
        attributes: Vec::new(),
        database: None,
        role: None,
    };
    hand.send(&[hello]);
    assert!(statuses_until(&mut hand, |r| matches!(r, Reply::Ready { .. })) >= 7, "every status at login");
    for _ in 0..2 {
        hand.send(&[Request::Query { sql: "VALUES 1".into(), ends: true, attributes: Vec::new(), multi: false }]);
        assert_eq!(statuses_until(&mut hand, |r| matches!(r, Reply::Complete(_))), 0, "nothing changed");
    }
}
