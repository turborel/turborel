//! A refusal not to be retried, SQLSTATE 08T01 (RULES.md D2486, D2487). The
//! client gives it as the server told it, tries no other host, and reads
//! it even when its Hello could not be sent, as a server may write it
//! before it reads one (D1452).

use std::io::{self, Cursor, Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::thread::JoinHandle;
use std::time::Duration;

use turborel::error::{Code, SqlError, SqlState};
use turborel_client::connection::{Connection, Trust};
use turborel_client::pool::{Pool, PoolConfig};
use turborel_client::settings::{Options, Settings};
use turborel_protocol::{Failure, HEADER, Reply};

use crate::common::state;

/// What the fake server tells.
const TOLD: &str = "the account is suspended, call support";

/// The Error frame refusing a client, not to be retried.
fn refusal() -> Vec<u8> {
    let failure = Failure::from(&SqlError::new(Code::Connection, TOLD).with_state(SqlState::REFUSED_NOT_RETRIED));
    let mut bytes = Vec::new();
    Reply::Error(failure).encode(&mut bytes);
    bytes
}

/// A fake server at loopback taking `n` connections, each refused, after
/// its Hello is read if `after_hello`, and held until its client closes.
/// It gives how many it took.
fn refusing(n: usize, after_hello: bool) -> (SocketAddr, JoinHandle<usize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let at = listener.local_addr().unwrap();
    let taken = std::thread::spawn(move || {
        for _ in 0..n {
            let (mut stream, _) = listener.accept().unwrap();
            if after_hello {
                let mut head = [0_u8; HEADER];
                stream.read_exact(&mut head).unwrap();
                let length = u32::from_le_bytes(head[1..5].try_into().unwrap());
                io::copy(&mut (&mut stream).take(u64::from(length)), &mut io::sink()).unwrap();
            }
            stream.write_all(&refusal()).unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            drop(io::copy(&mut stream, &mut io::sink()));
        }
        n
    });
    (at, taken)
}

/// A listener no client should reach, taking nothing.
fn untouched() -> TcpListener {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    listener
}

/// The settings of `uri`, read with no environment.
fn settings(uri: &str) -> Settings {
    Settings::resolve_in(&Options::from_uri(uri).unwrap(), |_| None).unwrap()
}

/// Verifies: [EXTENSION] RULES.md D2487, D2486, D201. A refusal of SQLSTATE 08T01,
/// written before the Hello is read or in reply to it, is given as the
/// server told it, and the next host of the list is never tried. A pool
/// gets it once, after one try. MC/DC of trying the next host, 08T01 or
/// not, is the last case of a_dead_address_is_passed_for_the_next, which
/// passes an address for the next.
#[test]
fn a_refusal_not_to_be_retried_ends_the_connecting() {
    for after_hello in [false, true] {
        let (at, taken) = refusing(2, after_hello);
        let next = untouched();
        let uri = format!("turborel://X@{at},{}/?tls_mode=disable", next.local_addr().unwrap());
        let refused = settings(&uri).connect().unwrap_err();
        assert_eq!((state(&refused), refused.message.as_str()), (("08T01", -919), TOLD), "after Hello {after_hello}");
        let pool = Pool::new(settings(&uri), PoolConfig { max: 1, wait: Duration::from_secs(1), ..PoolConfig::default() });
        assert_eq!(pool.get().err().unwrap().sqlstate, "08T01");
        assert_eq!(taken.join().unwrap(), 2);
        assert_eq!(next.accept().unwrap_err().kind(), io::ErrorKind::WouldBlock, "the next host is never tried");
    }
}

/// A stream whose writes fail, as a socket the server closed, its reads
/// giving `read`.
struct Closed(Cursor<Vec<u8>>);

impl Read for Closed {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl Write for Closed {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::ErrorKind::BrokenPipe.into())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Verifies: [EXTENSION] RULES.md D2487, D1452. A Hello that cannot be sent
/// gives the refusal the server wrote before it closed, as told. With
/// none waiting it gives the failure to send, SQLSTATE 08006.
#[test]
fn a_refusal_written_before_hello_is_read_when_hello_cannot_be_sent() {
    let refused = Connection::open(Closed(Cursor::new(refusal())), "X", &mut Trust).err().unwrap();
    assert_eq!((state(&refused), refused.message.as_str()), (("08T01", -919), TOLD));
    let lost = Connection::open(Closed(Cursor::new(Vec::new())), "X", &mut Trust).err().unwrap();
    assert_eq!(lost.sqlstate, "08006", "{}", lost.message);
}
