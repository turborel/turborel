//! \[DESIGN\] How a link between members is kept alive, and found dead
//! (RULES.md D1621). A member's link to another is a connection it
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
//! other member's name afresh (`sockets::connected`), keeping no address resolved
//! earlier.
//!
//! A link to a member whose round trips outlast the ticks may keep a
//! longer silence, as its own measure gives (`net/paced.rs`, RULES.md
//! D4060), never less than `SILENT_TICKS`.
//!
//! The silence is counted in the ticks this member's watch runs, not read
//! off the clock, so a member stalled for a while counts the stall as one
//! tick, as its consensus steps frames after the ticks due before them
//! (D1423). The bytes are read before the silence is judged, so it finds
//! those that arrived meanwhile. A member slow to run, or whose peers ran
//! as slowly in the same stall, drops no link of its own slowness.
//!
//! TCP keepalive is on for both ends as a second watch
//! (`sockets::keep_alive`), should the heartbeats stop with the program,
//! the connection idle.
//!
//! A link carries only what both its ends speak, as their hellos agreed
//! (`net/hello.rs`, D1680, D1681). A frame that needs a capability the
//! link lacks is withheld, as a frame lost. A link whose ends do not both
//! speak heartbeats carries none and is never dropped for silence, since
//! the other end, of a build without them, sends nothing while it has
//! nothing to send. TCP keepalive still watches it.
//!
//! A link whose ends both speak fragments writes a message longer than a
//! piece in pieces, and reads one so written whole (`net/frames.rs`,
//! RULES.md D3304). One that does not withholds a message longer than a
//! frame, which its reader would refuse.

use std::io;
use std::pin::Pin;
use std::sync::{Mutex, PoisonError};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, ReadBuf};
use turborel_replication::capabilities::{FRAGMENTS, HEARTBEATS};
use turborel_replication::{Capabilities, SILENT_TICKS};

use super::frames::{MAX_FRAME, Pieces, write_message};
use super::queue::{Counter, Queue};
use super::{read_frame, write_frame};

/// How a link beats, at each `tick`, and the ticks it may hear nothing
/// for, `silent`.
#[derive(Clone, Copy, Debug)]
pub(super) struct Beat {
    pub(super) tick: Duration,
    pub(super) silent: u64,
}

impl From<Duration> for Beat {
    /// Beats at each `tick`, hearing nothing for `SILENT_TICKS` at most.
    fn from(tick: Duration) -> Beat {
        Beat { tick, silent: SILENT_TICKS }
    }
}

/// Writes the frames of `queue` that the link's `spoken` set carries to
/// `stream`, a link this member made, a heartbeat at each tick of `beat`
/// it writes nothing else if heartbeats are spoken, and reads what the
/// other member sends back. It ends once a write or read fails, the other
/// end closes, the queue ends, or, heartbeats spoken, nothing is heard for
/// the silence `beat` allows, and says why.
pub(super) async fn carry<S: AsyncRead + AsyncWrite>(stream: S, queue: &Queue, (beat, spoken): (impl Into<Beat>, Capabilities)) -> String {
    let beat = beat.into();
    let tick = beat.tick;
    let heard = Mutex::new(Instant::now());
    let (reading, mut writing) = tokio::io::split(stream);
    let mut reading = Noting { inner: reading, heard: &heard };
    let beating = spoken.has(HEARTBEATS);
    tokio::select! {
        biased;
        why = drain(&mut reading) => why,
        why = only_if(beating, watch(&heard, beat)) => why,
        why = send(&mut writing, queue, (tick, spoken)) => why,
    }
}

/// Gives each frame read from `stream`, a link another member made, to
/// `take`, a heartbeat as an empty frame, and, heartbeats `spoken`, writes
/// a heartbeat back at each tick of `beat`. A message read in pieces, if
/// `spoken` has fragments, is given whole, what is held of it until then
/// counted in `taken`. It ends once a read or write fails, or, heartbeats
/// spoken, nothing is heard for the silence `beat` allows, and says why.
pub(super) async fn hear<S: AsyncRead + AsyncWrite>(
    stream: S,
    (beat, spoken): (impl Into<Beat>, Capabilities),
    taken: &Counter,
    mut take: impl FnMut(Vec<u8>),
) -> String {
    let beat = beat.into();
    let heard = Mutex::new(Instant::now());
    let (reading, mut writing) = tokio::io::split(stream);
    let mut reading = Noting { inner: reading, heard: &heard };
    let beating = spoken.has(HEARTBEATS);
    tokio::select! {
        biased;
        why = frames(&mut reading, spoken.has(FRAGMENTS).then(|| Pieces::new(taken)), &mut take) => why,
        why = only_if(beating, watch(&heard, beat)) => why,
        why = only_if(beating, beats(&mut writing, beat.tick)) => why,
    }
}

/// What `watching` ends with, if `on`, and never otherwise.
async fn only_if(on: bool, watching: impl Future<Output = String>) -> String {
    if on { watching.await } else { std::future::pending().await }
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

/// Gives each frame `reading` gives to `take` until a read fails, a
/// message read in pieces whole if there are `pieces` to join them.
async fn frames<R: AsyncRead + Unpin>(reading: &mut R, mut pieces: Option<Pieces<'_>>, take: &mut impl FnMut(Vec<u8>)) -> String {
    loop {
        let read = match pieces.as_mut() {
            Some(joining) => joining.next(reading).await,
            None => read_frame(reading).await,
        };
        match read {
            Ok(frame) => take(frame),
            Err(e) => return e.to_string(),
        }
    }
}

/// Writes each frame of `queue` that `spoken` carries, the others
/// withheld, or a heartbeat once a tick passes with none, if `spoken` has
/// heartbeats, until a write fails. A message longer than a piece is
/// written in pieces if `spoken` has fragments, and withheld if it is
/// longer than a frame and `spoken` has none (RULES.md D3304).
async fn send<W: AsyncWrite + Unpin>(writing: &mut W, queue: &Queue, (tick, spoken): (Duration, Capabilities)) -> String {
    let pieces = spoken.has(FRAGMENTS);
    loop {
        let frame = queue.next(tick).await.unwrap_or_default();
        // A frame the link does not speak is withheld, an empty one being a
        // heartbeat (`Capabilities::carries`).
        if !spoken.carries(&frame) || (!pieces && frame.len() > MAX_FRAME) {
            continue;
        }
        let written = if pieces { write_message(writing, &frame).await } else { write_frame(writing, &frame).await };
        if let Err(e) = written {
            return e.to_string();
        }
    }
}

/// Writes a heartbeat at each tick until a write fails.
async fn beats<W: AsyncWrite + Unpin>(writing: &mut W, tick: Duration) -> String {
    loop {
        tokio::time::sleep(tick).await;
        if let Err(e) = write_frame(writing, &[]).await {
            return e.to_string();
        }
    }
}

/// Ends once `heard` stayed the same for the silence `beat` allows, of its
/// own ticks, and says so. A tick it woke late for counts as one.
async fn watch(heard: &Mutex<Instant>, beat: Beat) -> String {
    let last = || *heard.lock().unwrap_or_else(PoisonError::into_inner);
    let (mut seen, mut silent) = (last(), 0_u64);
    while silent < beat.silent {
        tokio::time::sleep(beat.tick).await;
        let now = last();
        silent = if now == seen { silent.saturating_add(1) } else { 0 };
        seen = now;
    }
    format!("heard nothing for {} ticks of {:?}", beat.silent, beat.tick)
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
