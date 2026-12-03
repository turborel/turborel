//! \[EXTENSION\] The sockets of the links between members (RULES.md D1515,
//! D1621, D1622). A link's frames are small and each is answered, so none
//! waits to be sent with the next. Every connection a member makes or
//! takes sends each write at once, as a client's connection does
//! (`transport.rs`). Each has TCP keepalive on too, a second watch beside
//! the heartbeats (`net/alive.rs`), should they stop with the program, the
//! connection idle. A connection made resolves the member's name as it is
//! made, keeping no address resolved before, so a member made again at a
//! new address is reached at the address its name gives then. Every
//! address the name gives is tried at once, the first to connect taken,
//! so an address that refuses slowly or never answers does not spend the
//! attempt's time before the one that answers is tried (RULES.md D1621).

use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;
use turborel_replication::vr::VIEW_TIMEOUT_TICKS;

use crate::keepalive::Keepalive;

/// \[DESIGN\] The probes of TCP keepalive left unanswered before the
/// system drops a link. One is enough, as the heartbeats already let the
/// connection idle a view timeout first.
const PROBES: u32 = 1;
/// \[DESIGN\] The seconds between keepalive's probes, the least the
/// systems count.
const PROBE_INTERVAL: Duration = Duration::from_secs(1);
/// The milliseconds of a second, as the systems count keepalive's times.
const MS_PER_SECOND: u128 = 1000;

/// How a link resolves a member's host name and port to its addresses.
pub(super) type Names = Arc<dyn Fn(String, u16) -> Pin<Box<dyn Future<Output = io::Result<Vec<SocketAddr>>> + Send>> + Send + Sync>;

/// The system's resolution of names.
pub(super) fn system_names() -> Names {
    Arc::new(|host, port| Box::pin(async move { Ok(tokio::net::lookup_host((host.as_str(), port)).await?.collect()) }))
}

/// A connection made to `host` at `port`, its name resolved by `names`
/// now and every address it gives tried at once, the first to connect
/// taken and the others given up, sending each write at once and kept
/// alive for ticks of `tick`. Tried in turn, an address that refuses
/// slowly, as the loopback address of the other family does on Windows
/// in about two seconds, spent an attempt's few ticks before the address
/// that answers was tried, and the link was never made (RULES.md D1621).
pub(super) async fn connected(names: &Names, (host, port): (&str, u16), tick: Duration) -> io::Result<TcpStream> {
    let mut tries = JoinSet::new();
    for address in names(host.to_owned(), port).await? {
        tries.spawn(TcpStream::connect(address));
    }
    let mut failed = None;
    while let Some(tried) = tries.join_next().await {
        match tried.map_err(io::Error::from) {
            Ok(Ok(stream)) => return linked(stream, tick),
            Ok(Err(e)) | Err(e) => failed = Some(e),
        }
    }
    Err(failed.unwrap_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("{host} names no address"))))
}

/// A connection `listener` took and its peer, the connection sending each
/// write at once and kept alive for ticks of `tick`, or why it could not be
/// made to.
pub(super) async fn accepted(listener: &TcpListener, tick: Duration) -> io::Result<(Result<TcpStream, String>, SocketAddr)> {
    let (stream, peer) = listener.accept().await?;
    Ok((linked(stream, tick).map_err(|e| e.to_string()), peer))
}

/// `stream`, set to send each write at once, and kept alive.
fn linked(stream: TcpStream, tick: Duration) -> io::Result<TcpStream> {
    stream.set_nodelay(true)?;
    keep_alive(&stream, tick);
    Ok(stream)
}

/// Turns TCP keepalive on for a link's `stream`, its connection idle for
/// a view timeout of ticks of `tick` before the first probe, in whole
/// seconds (RULES.md D1622). A platform that cannot set the times keeps
/// its own, and one that cannot turn it on goes without, the heartbeats
/// watching the link all the same.
pub(super) fn keep_alive(stream: &TcpStream, tick: Duration) {
    let idle = tick.saturating_mul(u32::try_from(VIEW_TIMEOUT_TICKS).unwrap_or(u32::MAX));
    let idle = Duration::from_secs(idle.as_millis().div_ceil(MS_PER_SECOND).max(1).try_into().unwrap_or(u64::MAX));
    let times = Keepalive { idle: Some(idle), interval: Some(PROBE_INTERVAL), probes: Some(PROBES) };
    if times.apply(stream).is_err() {
        drop(Keepalive::default().apply(stream));
    }
}

// Unit tests. Both ends of a link send each write at once and are kept
// alive (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;

    /// A tick of these tests.
    const TICK: Duration = Duration::from_millis(150);

    /// Verifies: [EXTENSION] RULES.md D1515, D1622. A connection a member
    /// makes to another, and the one the other takes, each have TCP_NODELAY
    /// set, so a small frame is sent at once and not held for the next. Each
    /// has TCP keepalive on.
    #[test]
    fn both_ends_of_a_link_send_each_write_at_once() {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_io().build().unwrap();
        runtime.block_on(async {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let names = system_names();
            let (made, taken) = tokio::join!(connected(&names, ("127.0.0.1", port), TICK), accepted(&listener, TICK));
            let (made, taken) = (made.unwrap(), taken.unwrap().0.unwrap());
            assert!(made.nodelay().unwrap(), "the connection made");
            assert!(taken.nodelay().unwrap(), "the connection taken");
            assert!(socket2::SockRef::from(&made).keepalive().unwrap(), "the connection made");
            assert!(socket2::SockRef::from(&taken).keepalive().unwrap(), "the connection taken");
        });
    }

    /// Verifies: [DESIGN] RULES.md D1621. A member's name that gives first
    /// an address that never answers, one of TEST-NET-1 (RFC 5737), and
    /// then the address its member listens at, is reached within an
    /// attempt's three ticks, every address tried at once. Tried in turn,
    /// the first spent the attempt. Regression test (R-TEST-7). On Windows
    /// the loopback address of the other family refuses only after about
    /// two seconds, so the links of members named `localhost` and listening
    /// at 127.0.0.1 were never made.
    #[test]
    fn an_address_that_never_answers_does_not_keep_the_next_from_being_tried() {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let silent = SocketAddr::from(([192, 0, 2, 1], port));
            let good = SocketAddr::from(([127, 0, 0, 1], port));
            let names: Names = Arc::new(move |_, _| Box::pin(async move { Ok(vec![silent, good]) }));
            let attempt = tokio::time::timeout(TICK.saturating_mul(3), connected(&names, ("member", port), TICK));
            let taking = tokio::time::timeout(TICK.saturating_mul(3), accepted(&listener, TICK));
            let (made, taken) = tokio::join!(attempt, taking);
            assert!(made.is_ok_and(|m| m.is_ok()), "reached within an attempt");
            assert!(taken.is_ok_and(|t| t.is_ok_and(|t| t.0.is_ok())), "taken");
        });
    }

    /// Verifies: [DESIGN] RULES.md D1622. A link has TCP keepalive on, its
    /// first probe after a view timeout of ticks, rounded up to whole
    /// seconds, here a second and a half made two. Its probes are a second
    /// apart, and the first unanswered drops it.
    #[test]
    fn a_link_has_tcp_keepalive_after_a_view_timeout_of_quiet() {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_io().build().unwrap();
        runtime.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let stream = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
            keep_alive(&stream, TICK);
            let socket = socket2::SockRef::from(&stream);
            assert!(socket.keepalive().unwrap());
            #[cfg(target_os = "linux")]
            {
                assert_eq!(socket.tcp_keepalive_time().unwrap(), Duration::from_secs(2));
                assert_eq!(socket.tcp_keepalive_interval().unwrap(), Duration::from_secs(1));
                assert_eq!(socket.tcp_keepalive_retries().unwrap(), 1);
            }
        });
    }
}
