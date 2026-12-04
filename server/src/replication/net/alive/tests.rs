//! Unit tests of how a link is kept alive (RULES.md R-TEST-1, D1621). Each
//! end beats at every tick and drops a link heard from no more. A link
//! dropped is made again at the address its member's name gives now.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use turborel::db::Database;
use turborel::threads::BackgroundJob;
use turborel_replication::capabilities::{ASKED_CHANGES, HEARTBEATS, tags};
use turborel_replication::driver::Inbox;
use turborel_replication::vr::{HEARTBEAT_TICKS, VIEW_TIMEOUT_TICKS};
use turborel_replication::{Capabilities, ReplicaId, SILENT_TICKS, Transport};

use super::super::hello::{self, ONE_GROUP, Offer};
use super::super::queue::{Counter, Queue};
use super::super::sockets::Names;
use super::super::{HELLO, RETRY_TICKS, TcpTransport, read_frame, write_frame};
use super::{carry, hear};
use crate::replication::Links;

/// The tick of these tests.
const TICK: Duration = Duration::from_millis(20);

/// How long a link may hear nothing, `SILENT_TICKS` ticks of `TICK`.
fn silence() -> Duration {
    TICK.saturating_mul(u32::try_from(SILENT_TICKS).unwrap())
}

/// A link's queue, twice, one to put frames in and one for the link.
fn queued() -> (Arc<Queue>, Arc<Queue>) {
    let queue = Queue::new(Arc::default());
    (Arc::clone(&queue), queue)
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
        let (queue, carrying) = queued();
        let carried = tokio::spawn(async move { carry(near, &carrying, (TICK, Capabilities::built())).await });
        let mut empties = 0_u32;
        while empties < 3 {
            let frame = read_frame(&mut far).await.unwrap();
            assert!(frame.is_empty(), "{frame:?}");
            empties = empties.saturating_add(1);
            write_frame(&mut far, &[]).await.unwrap();
        }
        queue.push(Arc::from(b"frame".to_vec()), usize::MAX);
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
        let heard = tokio::spawn(async move {
            hear(near, (TICK, Capabilities::built()), &Counter::default(), |frame| keeping.lock().unwrap().push(frame)).await
        });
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
        let heard = tokio::spawn(async move {
            hear(near, (TICK, Capabilities::built()), &Counter::default(), |frame| keeping.lock().unwrap().push(frame)).await
        });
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
        let (queue, carrying) = queued();
        let linking = tokio::spawn(Arc::new(transport).link(ReplicaId(2), carrying, Database::new()));
        let (mut silent, _) = old.accept().await.unwrap();
        assert_eq!(hello(&mut silent).await, 1);
        *at.lock().unwrap() = new.local_addr().unwrap();
        let within = silence().saturating_add(TICK.saturating_mul(10));
        let (mut again, _) = tokio::time::timeout(within, new.accept()).await.expect("made again in time").unwrap();
        assert_eq!(hello(&mut again).await, 1);
        assert!(asked.load(Ordering::SeqCst) >= 2, "the name resolved at each attempt");
        queue.push(Arc::from(b"after".to_vec()), usize::MAX);
        let mut frame = read_frame(&mut again).await.unwrap();
        while frame.is_empty() {
            frame = read_frame(&mut again).await.unwrap();
        }
        assert_eq!(frame, b"after");
        linking.abort();
        drop(silent);
    });
}

/// The member a connection's hello names, its offer answered as member 2
/// of the one group, of a build offering every capability.
async fn hello(stream: &mut tokio::net::TcpStream) -> u32 {
    answer_as(stream, (Capabilities::built(), ONE_GROUP)).await.0
}

/// The member a connection's hello names and its offer, answered as member
/// 2 of group `group`, offering `offers`, and what member 2 makes of it.
async fn answer_as(
    stream: &mut tokio::net::TcpStream,
    (offers, group): (Capabilities, u64),
) -> (u32, Option<Offer>, Result<Capabilities, String>) {
    let mut bytes = [0_u8; hello::LEN];
    stream.read_exact(&mut bytes).await.unwrap();
    let (name, from) = hello::read_hello(&bytes);
    assert_eq!(name, HELLO.as_slice());
    let (theirs, first) = hello::offered(stream).await.unwrap();
    assert_eq!(first, None, "an offer first");
    let agreed = hello::answer(stream, Offer { offers, group, threads: None }, (from, theirs)).await;
    (from.0, theirs, agreed)
}

/// A frame of `tag`, its body a byte.
fn tagged(tag: u8) -> Vec<u8> {
    vec![tag, 0]
}

/// The frames `far` reads until one of `last`, heartbeats left out.
async fn read_until(far: &mut (impl tokio::io::AsyncRead + Unpin), last: u8) -> Vec<Vec<u8>> {
    let mut read = Vec::new();
    loop {
        let frame = read_frame(far).await.unwrap();
        let done = frame.first() == Some(&last);
        if !frame.is_empty() {
            read.push(frame);
        }
        if done {
            return read;
        }
    }
}

/// Verifies: [DESIGN] RULES.md D1681. A link whose ends do not both speak
/// asked view changes withholds ASKCHANGE and CHANGEANSWER, tags 13 and
/// 14, and carries the frames around them in order. One that speaks them
/// carries them. Neither speaks heartbeats, so the silent far end never
/// drops them.
#[test]
fn a_link_withholds_tags_13_and_14_from_a_member_without_them() {
    let frames = [tagged(tags::ASK_CHANGE), tagged(tags::PREPARE), tagged(tags::CHANGE_ANSWER), tagged(tags::ROOM)];
    let quiet = Capabilities::built().without(HEARTBEATS);
    for (spoken, expected) in [(quiet.without(ASKED_CHANGES), vec![tagged(tags::PREPARE), tagged(tags::ROOM)]), (quiet, frames.to_vec())] {
        let read = runtime().block_on(async {
            let (near, mut far) = tokio::io::duplex(1 << 16);
            let (queue, carrying) = queued();
            let carried = tokio::spawn(async move { carry(near, &carrying, (TICK, spoken)).await });
            for frame in &frames {
                queue.push(Arc::from(frame.clone()), usize::MAX);
            }
            let read = read_until(&mut far, tags::ROOM).await;
            carried.abort();
            read
        });
        assert_eq!(read, expected, "{:?}", spoken.names());
    }
}

/// Verifies: [DESIGN] RULES.md D1681. A link whose ends do not both speak
/// heartbeats, made or taken, sends none and is never dropped for the
/// other end's silence, which a member without them keeps while it has
/// nothing to send. Its frames still come and go. MC/DC against the link
/// that speaks them, which beats and is dropped once silent
/// (`a_link_made_beats_and_ends_once_silent`).
#[test]
fn a_link_without_heartbeats_beats_none_and_is_never_dropped_for_silence() {
    let spoken = Capabilities::built().without(HEARTBEATS);
    runtime().block_on(async {
        let (near, mut far) = tokio::io::duplex(1 << 16);
        let (queue, carrying) = queued();
        let carried = tokio::spawn(async move { carry(near, &carrying, (TICK, spoken)).await });
        tokio::time::sleep(silence().saturating_mul(3)).await;
        assert!(!carried.is_finished(), "a link made, kept through the silence");
        queue.push(Arc::from(b"frame".to_vec()), usize::MAX);
        assert_eq!(read_frame(&mut far).await.unwrap(), b"frame", "no heartbeat before it");
        carried.abort();

        let (hearing, mut speaker) = tokio::io::duplex(1 << 16);
        let taken = Arc::new(Mutex::new(Vec::new()));
        let keeping = Arc::clone(&taken);
        let heard =
            tokio::spawn(
                async move { hear(hearing, (TICK, spoken), &Counter::default(), |frame| keeping.lock().unwrap().push(frame)).await },
            );
        tokio::time::sleep(silence().saturating_mul(3)).await;
        assert!(!heard.is_finished(), "a link taken, kept through the silence");
        write_frame(&mut speaker, b"one").await.unwrap();
        tokio::time::sleep(TICK).await;
        assert_eq!(*taken.lock().unwrap(), [b"one".to_vec()]);
        let mut beat = [0_u8; 4];
        assert!(tokio::time::timeout(TICK.saturating_mul(3), speaker.read_exact(&mut beat)).await.is_err(), "no heartbeat back");
        heard.abort();
    });
}

/// Verifies: [DESIGN] RULES.md D1680, D1681. A member's transport links to
/// a member of a build without asked view changes, agrees in the hello on
/// the set both have and tells it (`Transport::capabilities`), and never
/// sends that member tags 13 and 14 while it sends the rest. Before any
/// hello nothing is known of the member. The older member offers no
/// heartbeats either, so its silence never drops the link.
#[test]
fn a_transport_speaks_to_an_older_member_without_what_it_lacks() {
    runtime().block_on(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let members = BTreeMap::from([(ReplicaId(1), "127.0.0.1:1".to_owned()), (ReplicaId(2), address)]);
        let links = Arc::new(Links::new(ReplicaId(1), &members));
        let transport = Arc::new(
            TcpTransport::new((ReplicaId(1), members), ("127.0.0.1:0".to_owned(), TICK), None, (Arc::new(Inbox::default()), links))
                .unwrap(),
        );
        assert_eq!(transport.capabilities(ReplicaId(2)), None, "no hello yet");
        let (queue, carrying) = queued();
        let linking = tokio::spawn(Arc::clone(&transport).link(ReplicaId(2), carrying, Database::new()));
        let (mut older, _) = listener.accept().await.unwrap();
        let older_offers = Capabilities::built().without(ASKED_CHANGES).without(HEARTBEATS);
        let (from, theirs, _) = answer_as(&mut older, (older_offers, ONE_GROUP)).await;
        assert_eq!((from, theirs), (1, Some(Offer { offers: Capabilities::built(), group: ONE_GROUP, threads: None })));
        for tag in [tags::ASK_CHANGE, tags::PREPARE, tags::CHANGE_ANSWER, tags::COMMIT] {
            queue.push(Arc::from(tagged(tag)), usize::MAX);
        }
        assert_eq!(read_until(&mut older, tags::COMMIT).await, [tagged(tags::PREPARE), tagged(tags::COMMIT)]);
        assert_eq!(transport.capabilities(ReplicaId(2)), Some(older_offers));
        linking.abort();
    });
}

/// Verifies: [DESIGN] RULES.md D1683. A member's transport whose link is
/// answered by a member of another group gives the link up, saying which
/// groups met, and never sends that member a frame or takes a set from it.
#[test]
fn a_transport_refuses_a_member_of_another_group() {
    runtime().block_on(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let members = BTreeMap::from([(ReplicaId(1), "127.0.0.1:1".to_owned()), (ReplicaId(2), address.clone())]);
        let links = Arc::new(Links::new(ReplicaId(1), &members));
        let transport = Arc::new(
            TcpTransport::new((ReplicaId(1), members), ("127.0.0.1:0".to_owned(), TICK), None, (Arc::new(Inbox::default()), links))
                .unwrap(),
        );
        let connecting = Arc::clone(&transport);
        let made = tokio::spawn(async move { connecting.connect((&address, ReplicaId(2)), (HELLO, true)).await.map(|(_, spoken)| spoken) });
        let (mut other, _) = listener.accept().await.unwrap();
        let (_, _, refused) = answer_as(&mut other, (Capabilities::built(), 4)).await;
        assert_eq!(refused, Err("member 1 is of group 0, and this member of group 4".to_owned()));
        let why = made.await.unwrap().unwrap_err();
        assert!(why.ends_with("member 2 is of group 4, and this member of group 0"), "{why}");
        assert_eq!(transport.capabilities(ReplicaId(2)), None);
    });
}

/// Verifies: [DESIGN] RULES.md D1680, D1681. A member's transport links to
/// a member of a build before offers, noted as one by its own connection,
/// which reads the hello and the frames and never answers. Once its wait for an answer is over, the link speaks
/// nothing and stays up. It sends the frames every build takes, withholds
/// tags 13 and 14, sends no heartbeat, and tells that the member speaks
/// nothing. The offer the older member read is a frame of no message to it.
#[test]
fn a_transport_speaks_nothing_to_a_member_that_never_answers_its_offer() {
    runtime().block_on(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let members = BTreeMap::from([(ReplicaId(1), "127.0.0.1:1".to_owned()), (ReplicaId(2), address)]);
        let links = Arc::new(Links::new(ReplicaId(1), &members));
        let transport = Arc::new(
            TcpTransport::new((ReplicaId(1), members), ("127.0.0.1:0".to_owned(), TICK), None, (Arc::new(Inbox::default()), links))
                .unwrap(),
        );
        transport.linked.lock().unwrap().offered(ReplicaId(2), (false, None));
        let (queue, carrying) = queued();
        let linking = tokio::spawn(Arc::clone(&transport).link(ReplicaId(2), carrying, Database::new()));
        let (mut elder, _) = listener.accept().await.unwrap();
        let mut bytes = [0_u8; hello::LEN];
        elder.read_exact(&mut bytes).await.unwrap();
        assert_eq!(hello::read_hello(&bytes), (HELLO.as_slice(), ReplicaId(1)));
        let offered = read_frame(&mut elder).await.unwrap();
        assert_eq!(offered.first(), Some(&tags::OFFER), "an offer, which this member refuses");
        for tag in [tags::ASK_CHANGE, tags::PREPARE, tags::CHANGE_ANSWER, tags::COMMIT] {
            queue.push(Arc::from(tagged(tag)), usize::MAX);
        }
        let read = tokio::time::timeout(silence().saturating_mul(10), read_until(&mut elder, tags::COMMIT)).await.unwrap();
        assert_eq!(read, [tagged(tags::PREPARE), tagged(tags::COMMIT)]);
        assert_eq!(transport.capabilities(ReplicaId(2)), Some(Capabilities::NONE));
        tokio::time::sleep(silence().saturating_mul(2)).await;
        assert!(!linking.is_finished(), "the link stays up");
        let mut beat = [0_u8; 4];
        assert!(tokio::time::timeout(TICK.saturating_mul(3), elder.read_exact(&mut beat)).await.is_err(), "no heartbeat");
        linking.abort();
    });
}

/// A job that does nothing, for a transport's asker.
struct Idle;

impl BackgroundJob for Idle {
    fn label(&self) -> &'static str {
        "turborel-idle"
    }

    fn run(&self, _db: &Database) -> turborel::error::Result<Option<Duration>> {
        Ok(None)
    }
}

/// A transport of member 1 whose member 2 is at `address`, and its inbox.
fn member_one(address: String) -> (Arc<TcpTransport>, Arc<Inbox>) {
    let members = BTreeMap::from([(ReplicaId(1), "127.0.0.1:1".to_owned()), (ReplicaId(2), address)]);
    let links = Arc::new(Links::new(ReplicaId(1), &members));
    let inbox = Arc::new(Inbox::default());
    let made = TcpTransport::new((ReplicaId(1), members), ("127.0.0.1:0".to_owned(), TICK), None, (Arc::clone(&inbox), links));
    (Arc::new(made.unwrap()), inbox)
}

/// Verifies: [DESIGN] RULES.md D1680, D1683. A member's transport takes a
/// connection of a member of a build before offers, the exact bytes such a
/// member writes, a hello and then its frames. Its first frame, which is
/// no offer, is handed the driver as the link's, the frames after it too,
/// and nothing is written back. The member is noted as one of such a
/// build.
#[test]
fn a_transport_takes_the_first_frame_of_a_member_that_makes_no_offer() {
    runtime().block_on(async {
        let (transport, inbox) = member_one("127.0.0.1:2".to_owned());
        let db = Database::new();
        let asker = db.job_asker(db.add_job(Arc::new(Idle)).unwrap());
        let (mut elder, taken) = tokio::io::duplex(1024);
        let mut bytes = b"TBREPL\0\x01".to_vec();
        bytes.extend_from_slice(&2_u32.to_le_bytes());
        elder.write_all(&bytes).await.unwrap();
        write_frame(&mut elder, &tagged(tags::PREPARE)).await.unwrap();
        write_frame(&mut elder, &tagged(tags::COMMIT)).await.unwrap();
        let reading = transport.read_frames(taken, &asker, &db);
        assert!(tokio::time::timeout(silence().saturating_mul(2), reading).await.is_err(), "the link stays up");
        assert_eq!(inbox.take(), [(ReplicaId(2), tagged(tags::PREPARE)), (ReplicaId(2), tagged(tags::COMMIT))]);
        assert!(transport.linked.lock().unwrap().elders.contains(&ReplicaId(2)), "noted as of a build before offers");
        let mut written = Vec::new();
        elder.read_to_end(&mut written).await.unwrap();
        assert!(written.is_empty(), "nothing written back: {written:?}");
    });
}

/// Verifies: [DESIGN] RULES.md D1680. A member's transport asks a part of
/// a member whose group link agreed no offers, as one of a build before
/// them, with the hello alone, which such a member reads, and makes no
/// offer it would refuse as a part's message.
#[test]
fn a_part_is_asked_of_a_member_that_makes_no_offer_without_one() {
    runtime().block_on(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (transport, _) = member_one(listener.local_addr().unwrap().to_string());
        transport.spoken.lock().unwrap().insert(ReplicaId(2), Capabilities::NONE);
        let connecting = Arc::clone(&transport);
        let made = tokio::spawn(async move { connecting.connect_part(ReplicaId(2)).await.map(|(_, spoken)| spoken) });
        let (mut elder, _) = listener.accept().await.unwrap();
        let mut bytes = [0_u8; hello::LEN];
        elder.read_exact(&mut bytes).await.unwrap();
        assert_eq!(hello::read_hello(&bytes), (crate::replication::parts::HELLO.as_slice(), ReplicaId(1)));
        assert_eq!(made.await.unwrap(), Ok(Capabilities::NONE));
        let mut written = Vec::new();
        elder.read_to_end(&mut written).await.unwrap();
        assert!(written.is_empty(), "an offer made: {written:?}");
    });
}

/// Verifies: [DESIGN] RULES.md D1680. A connection whose offer is not
/// answered within an attempt's time fails, as one to a member not yet
/// listening behind an address that takes connections, so it is made
/// again and never speaks nothing for good. Once that member's own
/// connection made no offer, so it is of a build before offers, the same
/// silence is spoken to without any capability. MC/DC of the two ways an
/// unanswered offer ends.
#[test]
fn an_offer_unanswered_speaks_nothing_only_to_a_member_noted_older() {
    runtime().block_on(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let (transport, _) = member_one(address.clone());
        let attempt = |by: Arc<TcpTransport>, to: String| {
            tokio::spawn(async move { by.connect((&to, ReplicaId(2)), (HELLO, true)).await.map(|(_, spoken)| spoken) })
        };
        let unknown = attempt(Arc::clone(&transport), address.clone());
        let (_held, _) = listener.accept().await.unwrap();
        let why = unknown.await.unwrap().unwrap_err();
        assert!(why.contains("no answer to the offer within"), "{why}");
        transport.linked.lock().unwrap().offered(ReplicaId(2), (false, None));
        let older = attempt(Arc::clone(&transport), address);
        let (_kept, _) = listener.accept().await.unwrap();
        assert_eq!(older.await.unwrap(), Ok(Capabilities::NONE));
    });
}
