//! Unit tests of how a link is kept alive (RULES.md R-TEST-1, D1621). Each
//! end beats at every tick and drops a link heard from no more. A link
//! dropped is made again at the address its member's name gives now.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::AsyncReadExt;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use turborel::db::Database;
use turborel_replication::driver::Inbox;
use turborel_replication::vr::{HEARTBEAT_TICKS, VIEW_TIMEOUT_TICKS};
use turborel_replication::{ReplicaId, SILENT_TICKS};

use super::super::{HELLO, RETRY_TICKS, TcpTransport, read_frame, write_frame};
use super::{Names, carry, hear, keep_alive};
use crate::replication::Links;

/// The tick of these tests.
const TICK: Duration = Duration::from_millis(20);

/// How long a link may hear nothing, `SILENT_TICKS` ticks of `TICK`.
fn silence() -> Duration {
    TICK.saturating_mul(u32::try_from(SILENT_TICKS).unwrap())
}

/// A runtime of one thread, with its I/O and timers.
fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread().enable_io().enable_time().build().unwrap()
}

/// Verifies: [DESIGN] RULES.md D1621. The silence a link may keep, a
/// tick's wait, an attempt to connect and a primary's heartbeat come
/// within a view timeout, so a link found dead is made again before a
/// backup gives its primary up.
#[test]
fn a_link_found_dead_is_made_again_within_a_view_timeout() {
    let made_again = SILENT_TICKS.saturating_add(1).saturating_add(u64::from(RETRY_TICKS)).saturating_add(HEARTBEAT_TICKS);
    assert!(made_again <= VIEW_TIMEOUT_TICKS, "{made_again} ticks");
}

/// Verifies: [DESIGN] RULES.md D1621. A link this member made sends a
/// heartbeat, an empty frame, at each tick it sends nothing else, and its
/// frames as they come. While the other end sends anything back it
/// lasts. Once the other end is silent for `SILENT_TICKS` ticks it ends,
/// though its writes still succeed, and says so.
#[test]
fn a_link_made_beats_and_ends_once_silent() {
    runtime().block_on(async {
        let (near, mut far) = tokio::io::duplex(1 << 16);
        let (tx, mut queue) = mpsc::channel(8);
        let carried = tokio::spawn(async move { carry(near, &mut queue, TICK).await });
        let mut empties = 0_u32;
        while empties < 3 {
            let frame = read_frame(&mut far).await.unwrap();
            assert!(frame.is_empty(), "{frame:?}");
            empties = empties.saturating_add(1);
            write_frame(&mut far, &[]).await.unwrap();
        }
        tx.send(b"frame".to_vec()).await.unwrap();
        let mut frame = read_frame(&mut far).await.unwrap();
        while frame.is_empty() {
            frame = read_frame(&mut far).await.unwrap();
        }
        assert_eq!(frame, b"frame");
        let silent_from = Instant::now();
        let why = carried.await.unwrap();
        assert!(why.contains("heard nothing"), "{why}");
        assert!(silent_from.elapsed() >= silence().saturating_sub(TICK), "{:?}", silent_from.elapsed());
        drop(far);
    });
}

/// Verifies: [DESIGN] RULES.md D1621. A link another member made has its
/// frames given as they come, a heartbeat as an empty frame, and a
/// heartbeat sent back at each tick. Once the other end is silent for
/// `SILENT_TICKS` ticks, it ends and says so.
#[test]
fn a_link_taken_beats_back_and_ends_once_silent() {
    runtime().block_on(async {
        let (near, mut far) = tokio::io::duplex(1 << 16);
        let taken = Arc::new(Mutex::new(Vec::new()));
        let keeping = Arc::clone(&taken);
        let heard = tokio::spawn(async move { hear(near, TICK, |frame| keeping.lock().unwrap().push(frame)).await });
        write_frame(&mut far, b"one").await.unwrap();
        write_frame(&mut far, &[]).await.unwrap();
        assert!(read_frame(&mut far).await.unwrap().is_empty(), "a heartbeat back");
        let why = heard.await.unwrap();
        assert!(why.contains("heard nothing"), "{why}");
        assert_eq!(*taken.lock().unwrap(), [b"one".to_vec(), Vec::new()]);
        drop(far);
    });
}

/// Verifies: [DESIGN] RULES.md D1621, D1423. A link whose member stalls
/// for many ticks, the other end silent through the stall too, as when
/// both run in one stalled process or the member's machine is starved,
/// counts the stall as one tick of silence. So it lasts once the stall
/// ends, and the other end's frames are heard. Regression test (R-TEST-7).
/// The silence was read off the clock, so a stall longer than
/// `SILENT_TICKS` ticks dropped every link of a member as it resumed.
#[test]
fn a_link_counts_its_own_stall_as_one_tick() {
    runtime().block_on(async {
        let (near, mut far) = tokio::io::duplex(1 << 16);
        let taken = Arc::new(Mutex::new(Vec::new()));
        let keeping = Arc::clone(&taken);
        let heard = tokio::spawn(async move { hear(near, TICK, |frame| keeping.lock().unwrap().push(frame)).await });
        tokio::time::sleep(TICK / 2).await;
        std::thread::sleep(silence().saturating_mul(3));
        tokio::time::sleep(TICK / 2).await;
        write_frame(&mut far, b"after").await.unwrap();
        tokio::time::sleep(TICK.saturating_mul(2)).await;
        assert!(!heard.is_finished(), "the link lasts its own stall");
        assert_eq!(*taken.lock().unwrap(), [b"after".to_vec()]);
        drop(far);
        let why = heard.await.unwrap();
        assert!(!why.contains("heard nothing"), "{why}");
    });
}

/// Verifies: [DESIGN] RULES.md D1621. A member's link whose other end
/// goes silent, its connection still open, as when the member is made
/// again at a new address and its old one drops every packet, is dropped
/// within a few ticks and made again. The attempt resolves the member's
/// name afresh, so it reaches the address the name gives now, never one
/// resolved before, and the frames sent after go there.
#[test]
fn a_silent_link_is_made_again_at_the_address_its_name_gives_now() {
    runtime().block_on(async {
        let (old, new) = (TcpListener::bind("127.0.0.1:0").await.unwrap(), TcpListener::bind("127.0.0.1:0").await.unwrap());
        let at = Arc::new(Mutex::new(old.local_addr().unwrap()));
        let asked = Arc::new(AtomicUsize::new(0));
        let (resolving, counted) = (Arc::clone(&at), Arc::clone(&asked));
        let names: Names = Arc::new(move |host, port| {
            assert_eq!((host.as_str(), port), ("member2", 7));
            counted.fetch_add(1, Ordering::SeqCst);
            let address: SocketAddr = *resolving.lock().unwrap();
            Box::pin(async move { Ok(vec![address]) })
        });
        let members = BTreeMap::from([(ReplicaId(1), "127.0.0.1:1".to_owned()), (ReplicaId(2), "member2:7".to_owned())]);
        let links = Arc::new(Links::new(ReplicaId(1), &members));
        let mut transport =
            TcpTransport::new((ReplicaId(1), members), ("127.0.0.1:0".to_owned(), TICK), None, (Arc::new(Inbox::default()), links))
                .unwrap();
        transport.names = names;
        let (tx, queue) = mpsc::channel(8);
        let linking = tokio::spawn(Arc::new(transport).link(ReplicaId(2), queue, Database::new()));
        let (mut silent, _) = old.accept().await.unwrap();
        assert_eq!(hello(&mut silent).await, 1);
        *at.lock().unwrap() = new.local_addr().unwrap();
        let within = silence().saturating_add(TICK.saturating_mul(10));
        let (mut again, _) = tokio::time::timeout(within, new.accept()).await.expect("made again in time").unwrap();
        assert_eq!(hello(&mut again).await, 1);
        assert!(asked.load(Ordering::SeqCst) >= 2, "the name resolved at each attempt");
        tx.send(b"after".to_vec()).await.unwrap();
        let mut frame = read_frame(&mut again).await.unwrap();
        while frame.is_empty() {
            frame = read_frame(&mut again).await.unwrap();
        }
        assert_eq!(frame, b"after");
        linking.abort();
        drop(silent);
    });
}

/// Verifies: [DESIGN] RULES.md D1622. A link has TCP keepalive on, its
/// first probe after a view timeout of ticks, rounded up to whole seconds,
/// here a second and a half made two. Its probes are a second apart, and
/// the first unanswered drops it.
#[test]
fn a_link_has_tcp_keepalive_after_a_view_timeout_of_quiet() {
    runtime().block_on(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let stream = tokio::net::TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
        keep_alive(&stream, Duration::from_millis(150));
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

/// The member a connection's hello names.
async fn hello(stream: &mut tokio::net::TcpStream) -> u32 {
    let mut hello = [0_u8; 12];
    stream.read_exact(&mut hello).await.unwrap();
    assert_eq!(&hello[..8], HELLO.as_slice());
    u32::from_le_bytes(hello[8..].try_into().unwrap())
}
