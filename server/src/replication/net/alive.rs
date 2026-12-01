//! \[DESIGN\] How a link between members is kept alive, and found dead
//! (RULES.md D1621, D1622). A member's link to another is a connection it
//! makes and writes its frames to, and the other end reads them. A write
//! succeeds into a connection whose other end went away without closing
//! it, as a member's does when it is made again at a new address and its
//! old one drops every packet. So a link only written would never be found
//! dead, and its member never reached again.
//!
//! So each link carries heartbeats both ways, each an empty frame. The
//! member that made it sends one at each tick it sends nothing else
//! (`carry`), and the member that took it sends one back at each tick
//! (`hear`). Each end reads what the other sends, and drops the
//! connection once it heard nothing for `SILENT_TICKS` ticks, the silence
//! counted from the last byte read, never from a write. The member that
//! made it makes it again a tick later, and each attempt resolves the
//! other member's name afresh (`dial`), keeping no address resolved
//! earlier.
//!
//! The silence is counted in the ticks this member's watch runs, not read
//! off the clock, so a member stalled for a while counts the stall as one
//! tick, as its consensus steps frames after the ticks due before them
//! (D1423). The bytes are read before the silence is judged, so it finds
//! those that arrived meanwhile. A member slow to run, or whose peers ran
//! as slowly in the same stall, drops no link of its own slowness.
//!
//! TCP keepalive is on for both ends as a second watch (`keep_alive`),
//! should the heartbeats stop with the program, the connection idle.

use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use turborel_replication::SILENT_TICKS;
use turborel_replication::vr::VIEW_TIMEOUT_TICKS;

use super::{read_frame, write_frame};
use crate::keepalive::Keepalive;

/// \[DESIGN\] The probes of TCP keepalive left unanswered before the
/// system drops a link. One is enough, as the heartbeats already let the
/// connection idle a view timeout first.
const PROBES: u32 = 1;
/// \[DESIGN\] The seconds between keepalive's probes, the least the
/// systems count.
const PROBE_INTERVAL: Duration = Duration::from_secs(1);

/// How a link resolves a member's host name and port to its addresses.
pub(super) type Names = Arc<dyn Fn(String, u16) -> Pin<Box<dyn Future<Output = io::Result<Vec<SocketAddr>>> + Send>> + Send + Sync>;

/// The system's resolution of names.
pub(super) fn system_names() -> Names {
    Arc::new(|host, port| Box::pin(async move { Ok(tokio::net::lookup_host((host.as_str(), port)).await?.collect()) }))
}

/// A connection to `host` at `port`, its name resolved by `names` now,
/// each address it gives tried in turn.
pub(super) async fn dial(names: &Names, host: &str, port: u16) -> io::Result<TcpStream> {
    let mut failed = None;
    for address in names(host.to_owned(), port).await? {
        match TcpStream::connect(address).await {
            Ok(stream) => return Ok(stream),
            Err(e) => failed = Some(e),
        }
    }
    Err(failed.unwrap_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("{host} names no address"))))
}

/// Turns TCP keepalive on for a link's `stream`, its connection idle for
/// a view timeout of ticks of `tick` before the first probe, in whole
/// seconds. A platform that cannot set the times keeps its own, and one
/// that cannot turn it on goes without, the heartbeats watching the link
/// all the same.
pub(super) fn keep_alive(stream: &TcpStream, tick: Duration) {
    let idle = tick.saturating_mul(u32::try_from(VIEW_TIMEOUT_TICKS).unwrap_or(u32::MAX));
    let idle = Duration::from_secs(idle.as_millis().div_ceil(1000).max(1).try_into().unwrap_or(u64::MAX));
    let times = Keepalive { idle: Some(idle), interval: Some(PROBE_INTERVAL), probes: Some(PROBES) };
    if times.apply(stream).is_err() {
        drop(Keepalive::default().apply(stream));
    }
}

/// Writes the frames of `queue` to `stream`, a link this member made, a
/// heartbeat at each tick of `tick` it writes nothing else, and reads what
/// the other member sends back. It ends once a write or read fails, the
/// other end closes, the queue ends, or nothing is heard for
/// `SILENT_TICKS`, and says why.
pub(super) async fn carry<S: AsyncRead + AsyncWrite>(stream: S, queue: &mut mpsc::Receiver<Vec<u8>>, tick: Duration) -> String {
    let heard = Mutex::new(Instant::now());
    let (reading, mut writing) = tokio::io::split(stream);
    let mut reading = Noting { inner: reading, heard: &heard };
    tokio::select! {
        biased;
        why = drain(&mut reading) => why,
        why = watch(&heard, tick) => why,
        why = send(&mut writing, queue, tick) => why,
    }
}

/// Gives each frame read from `stream`, a link another member made, to
/// `take`, a heartbeat as an empty frame, and writes a heartbeat back at
/// each tick of `tick`. It ends once a read or write fails, or nothing is
/// heard for `SILENT_TICKS`, and says why.
pub(super) async fn hear<S: AsyncRead + AsyncWrite>(stream: S, tick: Duration, mut take: impl FnMut(Vec<u8>)) -> String {
    let heard = Mutex::new(Instant::now());
    let (reading, mut writing) = tokio::io::split(stream);
    let mut reading = Noting { inner: reading, heard: &heard };
    tokio::select! {
        biased;
        why = frames(&mut reading, &mut take) => why,
        why = watch(&heard, tick) => why,
        why = beat(&mut writing, tick) => why,
    }
}

/// Reads and drops what `reading` gives until it fails or ends.
async fn drain<R: AsyncRead + Unpin>(reading: &mut R) -> String {
    let mut bytes = [0_u8; 64];
    loop {
        match reading.read(&mut bytes).await {
            Ok(0) => return "the other member closed the link".to_owned(),
            Ok(_) => {}
            Err(e) => return e.to_string(),
        }
    }
}

/// Gives each frame `reading` gives to `take` until a read fails.
async fn frames<R: AsyncRead + Unpin>(reading: &mut R, take: &mut impl FnMut(Vec<u8>)) -> String {
    loop {
        match read_frame(reading).await {
            Ok(frame) => take(frame),
            Err(e) => return e.to_string(),
        }
    }
}

/// Writes each frame of `queue`, or a heartbeat once a tick passes with
/// none, until a write fails or the queue ends.
async fn send<W: AsyncWrite + Unpin>(writing: &mut W, queue: &mut mpsc::Receiver<Vec<u8>>, tick: Duration) -> String {
    loop {
        let written = match tokio::time::timeout(tick, queue.recv()).await {
            Ok(Some(frame)) => write_frame(writing, &frame).await,
            Ok(None) => return "the transport stopped".to_owned(),
            Err(_) => write_frame(writing, &[]).await,
        };
        if let Err(e) = written {
            return e.to_string();
        }
    }
}

/// Writes a heartbeat at each tick until a write fails.
async fn beat<W: AsyncWrite + Unpin>(writing: &mut W, tick: Duration) -> String {
    loop {
        tokio::time::sleep(tick).await;
        if let Err(e) = write_frame(writing, &[]).await {
            return e.to_string();
        }
    }
}

/// Ends once `heard` stayed the same for `SILENT_TICKS` of its own ticks
/// of `tick`, and says so. A tick it woke late for counts as one.
async fn watch(heard: &Mutex<Instant>, tick: Duration) -> String {
    let last = || *heard.lock().unwrap_or_else(PoisonError::into_inner);
    let (mut seen, mut silent) = (last(), 0_u64);
    while silent < SILENT_TICKS {
        tokio::time::sleep(tick).await;
        let now = last();
        silent = if now == seen { silent.saturating_add(1) } else { 0 };
        seen = now;
    }
    format!("heard nothing for {SILENT_TICKS} ticks of {tick:?}")
}

/// A reader that notes when bytes last arrived.
struct Noting<'a, R> {
    inner: R,
    heard: &'a Mutex<Instant>,
}

impl<R: AsyncRead + Unpin> AsyncRead for Noting<'_, R> {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let before = buf.filled().len();
        let polled = Pin::new(&mut this.inner).poll_read(cx, buf);
        if matches!(polled, Poll::Ready(Ok(()))) && buf.filled().len() > before {
            *this.heard.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
        }
        polled
    }
}

#[cfg(test)]
mod tests;
