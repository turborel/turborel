//! A server for tests to connect to, and a stream to it to speak the
//! protocol by hand. The server runs on a thread of its own, bound as
//! `turboreld` binds, by its database's settings. With the feature `server`.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::thread::JoinHandle;

use tokio::sync::oneshot;
use turborel::db::Database;
use turborel::value::{Decimal, Value};
use turborel_client::connection::{self, Connection, Trust};
use turborel_protocol::{Failure, HEADER, Reply, Request, header};
use turborel_server::auth::{Authenticator, Trust as Trusted};
use turborel_server::databases::{Databases, Opener};
use turborel_server::listening;
use turborel_server::logins::Logins;
use turborel_server::native::Native;
use turborel_server::server::{Protocol, Server};
use turborel_server::settings::PORT;
use turborel_server::shown::Operator;

/// Sets `db`'s whole-number setting `name` to `n`.
pub fn set(db: &Database, name: &str, n: i128) {
    db.set_setting(name, &Value::Exact(Decimal::new(n, 0))).unwrap();
}

/// A server running on a thread of its own, on a runtime of its own,
/// listening where its settings say. That is 127.0.0.1, on a port the
/// system chose, unless they say otherwise. It is stopped when dropped.
pub struct Running {
    /// Its first TCP address.
    pub address: SocketAddr,
    /// Where it listens.
    pub names: Vec<String>,
    /// What ends its connections at an operator's word.
    pub operator: Operator,
    /// What checks its logins, to read the failures it counts.
    pub logins: Arc<Logins>,
    /// The databases it serves beside its default (RULES.md D1551).
    pub databases: Databases,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

/// A server of `db`, its settings `set` as named, trusting clients of this
/// machine, with `more` authenticators beside. It is bound as `turboreld`
/// binds, by the settings, which a test may have set before.
pub fn start_with(db: &Database, settings: &[(&str, i128)], more: Vec<Arc<dyn Authenticator>>) -> Running {
    started(db, (settings, None), more, None)
}

/// A server of `db` as `start` makes, `opener` opening the databases its
/// SERVER.DATABASES lists (RULES.md D1551).
pub fn start_opening(db: &Database, opener: Arc<dyn Opener>) -> Running {
    started(db, (&[], None), vec![], Some(opener))
}

/// A server of `db`, a database of a cluster's range, listening at `port`
/// as `start` makes it. The port is given as a default kept nowhere, as a
/// setting the database keeps is the range's, carried by its log to every
/// node that follows the range.
pub fn start_at(db: &Database, port: u16) -> Running {
    started(db, (&[], Some(port)), vec![], None)
}

/// A server of `db` as `start_with` makes, `opener` opening the databases
/// its SERVER.DATABASES lists, if given, listening at `port` given as a
/// default if one is given.
fn started(
    db: &Database,
    (settings, port): (&[(&str, i128)], Option<u16>),
    more: Vec<Arc<dyn Authenticator>>,
    opener: Option<Arc<dyn Opener>>,
) -> Running {
    let (stop, stopped) = oneshot::channel::<()>();
    let (tell, told) = std::sync::mpsc::channel();
    let mut server = Server::new(db.clone()).unwrap();
    if let Some(opener) = opener {
        server.set_opener(opener);
    }
    let any = Value::Exact(Decimal::new(0, 0));
    if let Some(port) = port {
        db.set_setting_default(PORT, &Value::Exact(Decimal::new(i128::from(port), 0))).unwrap();
    } else if db.set_setting(PORT, &any).is_err() {
        // A database following a group's log takes no change (RULES.md
        // D57), so its server is given the port as a default kept nowhere.
        db.set_setting_default(PORT, &any).unwrap();
    }
    for (name, n) in settings {
        set(db, name, *n);
    }
    let (operator, logins, databases) = (server.operator(), server.logins(), server.databases());
    server.add_authenticator(Arc::new(Trusted)).unwrap();
    for authenticator in more {
        server.add_authenticator(authenticator).unwrap();
    }
    let thread = std::thread::spawn(move || {
        // A runtime as turboreld's, of two I/O threads.
        let runtime = turborel_server::runtime::runtime(Some(2)).unwrap();
        runtime.block_on(async move {
            let native: Arc<dyn Protocol> = Arc::new(Native);
            let endpoints = listening::bind(server.database(), &native).await.unwrap();
            tell.send(endpoints.iter().map(|e| e.listener.address()).collect::<Vec<_>>()).unwrap();
            server.serve(endpoints, async { drop(stopped.await) }).await;
        });
    });
    let names = told.recv().unwrap();
    Running { address: names.first().unwrap().parse().unwrap(), names, operator, logins, databases, stop: Some(stop), thread: Some(thread) }
}

/// A server of `db`, its settings `set` as named, trusting clients of this
/// machine.
pub fn start(db: &Database, settings: &[(&str, i128)]) -> Running {
    start_with(db, settings, vec![])
}

impl Running {
    /// A connection as `user`, trusted.
    pub fn connect(&self, user: &str) -> Connection<TcpStream> {
        connection::connect(self.address, user, &mut Trust).unwrap()
    }

    /// A raw stream to the server, to speak the protocol by hand.
    pub fn raw(&self) -> Raw {
        Raw(TcpStream::connect(self.address).unwrap())
    }

    /// Stops the server, and waits until it has.
    pub fn stop(mut self) {
        self.halt();
    }

    fn halt(&mut self) {
        if let Some(stop) = self.stop.take() {
            // The server may have stopped already.
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.halt();
    }
}

/// A stream to a server, spoken to message by message.
pub struct Raw(pub TcpStream);

impl Raw {
    /// Sends `request`.
    pub fn send(&mut self, request: &Request) {
        let mut bytes = Vec::new();
        request.encode(&mut bytes);
        self.0.write_all(&bytes).unwrap();
    }

    /// Sends `bytes` as they are.
    pub fn send_bytes(&mut self, bytes: &[u8]) {
        self.0.write_all(bytes).unwrap();
    }

    /// The next reply; `None` once the server has closed the connection.
    pub fn receive(&mut self) -> Option<Reply> {
        let mut head = [0_u8; HEADER];
        self.0.read_exact(&mut head).ok()?;
        let (kind, length) = header(head, u32::MAX).unwrap();
        let mut body = vec![0_u8; length];
        self.0.read_exact(&mut body).unwrap();
        Some(Reply::decode(kind, &body).unwrap())
    }

    /// The failure the server sends, then closes the connection after,
    /// the end read clean (`ended`).
    pub fn refusal(&mut self) -> Failure {
        let Some(Reply::Error(failure)) = self.receive() else { panic!("no error") };
        self.ended();
        failure
    }

    /// Reads the end of the stream, and fails if the connection was reset
    /// in its place or more came. A server that closes with what the client
    /// sent unread resets the connection, and on Windows the client then
    /// loses what it had not read yet (RULES.md D3090).
    pub fn ended(&mut self) {
        let mut more = [0_u8; 1];
        assert_eq!(self.0.read(&mut more).map_err(|e| e.kind()), Ok(0), "the end, not a reset");
    }

    /// Says Hello as `user`, trusted, and takes Ready.
    pub fn hello(&mut self, user: &str) {
        self.send_hello(user);
        assert!(matches!(self.receive(), Some(Reply::Ready { .. })));
    }

    /// Says Hello as `user`, trusted, and takes the refusal, once the
    /// server has closed the connection after it.
    pub fn hello_refused(&mut self, user: &str) -> Failure {
        self.send_hello(user);
        self.refusal()
    }

    /// Sends Hello as `user`, trusted.
    fn send_hello(&mut self, user: &str) {
        self.send(&Request::Hello {
            version: turborel_protocol::VERSION,
            user: user.into(),
            mechanism: "trust".into(),
            initial: vec![],
            capabilities: vec![],
            attributes: vec![],
            database: None,
            role: None,
        });
    }
}
