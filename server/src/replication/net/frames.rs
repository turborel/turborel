//! \[DESIGN\] The frames of the links between nodes, the pieces a long
//! message is written in, and the time an attempt to connect is given
//! (RULES.md D57, D3103, D3304). The group's link, a part's and a service
//! link frame alike.
//!
//! A frame is its length, a u32, and then its bytes. A reader takes no
//! frame longer than `MAX_FRAME`, and drops the connection that sends one.
//!
//! A link whose both ends speak `FRAGMENTS` writes a message longer than
//! `PIECE` as several pieces, each a frame of its own. The length word of
//! every piece but the last has its top bit set (`MORE`), which no length
//! within `MAX_FRAME` sets, so the protocol's version stays 1, and a reader
//! of a build before fragments refuses such a word as a frame past
//! `MAX_FRAME`, as it refused before. Each piece is within `MAX_FRAME` and
//! one past it is refused as before. The reader joins the pieces and takes
//! the message whole once its last arrives. Its bytes until then are
//! counted in the database's memory budget (`TAKEN_RESERVATION`), and a
//! message past `MAX_MESSAGE` drops the connection. A heartbeat, an empty
//! frame, may come between pieces, and is heard as one. Every byte of a
//! piece read counts as heard, so a long message keeps its link alive as it
//! crosses (`net/alive.rs`).
//!
//! A service link (TBSERV, RULES.md D3102) is new in this release, so both
//! its ends always speak pieces, with no capability asked. A request, as an
//! Append of a whole transaction's records, and an answer, as an object's
//! bytes, are each written as a message and read whole, the client's side
//! blocking (`frames/blocking.rs`), the node's counted in its budget.

mod blocking;

use std::future::Future;
use std::io;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use turborel::error::Result;

pub(in crate::replication) use self::blocking::{read_message_blocking, write_message_blocking};
use super::queue::Counter;
use super::refused;

/// \[DESIGN\] The longest frame taken. It is large, as a view change may
/// carry a log. It is a bound of the links' format, the longest frame a
/// reader of every build takes, so it is fixed (RULES.md D3928). A longer
/// message is written in pieces within it.
pub(in crate::replication) const MAX_FRAME: usize = 256 * 1024 * 1024;
/// \[DESIGN\] The longest piece of a message written in pieces. It is
/// `MAX_FRAME`, the longest frame a reader of every build takes, so a
/// message within it is written as one frame, as before pieces were.
pub(in crate::replication) const PIECE: usize = MAX_FRAME;
/// \[DESIGN\] The bit of a piece's length word that says more pieces of its
/// message follow (RULES.md D3304). It is the word's top bit, which no
/// length within `MAX_FRAME` sets.
pub(in crate::replication) const MORE: u32 = 0x8000_0000;
/// \[DESIGN\] The longest message read in pieces (RULES.md D3304). It is
/// the most bytes a frame's length word counted before pieces, the longest
/// message a writer of any build could form, so no message the consensus
/// sends is refused for its length alone. A reader past it drops the
/// connection, as one past `MAX_FRAME` does.
pub(in crate::replication) const MAX_MESSAGE: usize = 0xFFFF_FFFF;
/// \[DESIGN\] The most of a frame's bytes reserved before they arrive
/// (RULES.md D3928). Past it, the buffer grows as they do, doubling, so a
/// header alone holds little, whatever length it says, and a longer frame
/// costs under twice its bytes in copies whatever this is. It is the most
/// a receive hands up at once, a full IP packet's 64 KiB, which a
/// network card's receive offload joins segments into, so a frame that
/// arrives in one receive is read into one buffer.
const RESERVED: usize = 64 * 1024;

/// Writes `frame`, its length and then its bytes.
pub(in crate::replication) async fn write_frame<S: AsyncWrite + Unpin>(stream: &mut S, frame: &[u8]) -> io::Result<()> {
    write_piece(stream, frame, false).await
}

/// \[DESIGN\] Writes `message`, as one frame if it is within `PIECE`, and
/// otherwise as pieces of `PIECE` bytes, each but the last marked `MORE`
/// (RULES.md D3304).
pub(in crate::replication) async fn write_message<S: AsyncWrite + Unpin>(stream: &mut S, message: &[u8]) -> io::Result<()> {
    write_pieces(stream, message, PIECE).await
}

/// Writes `message` as `write_message` does, in pieces of `piece` bytes at
/// most, which a test makes small.
pub(in crate::replication) async fn write_pieces<S: AsyncWrite + Unpin>(stream: &mut S, message: &[u8], piece: usize) -> io::Result<()> {
    if message.len() > MAX_MESSAGE {
        return Err(io::Error::other(format!("a message of {} bytes, past {MAX_MESSAGE}", message.len())));
    }
    let mut rest = message;
    while let Some((piece, after)) = rest.split_at_checked(piece.clamp(1, PIECE)).filter(|(_, after)| !after.is_empty()) {
        write_piece(stream, piece, true).await?;
        rest = after;
    }
    write_piece(stream, rest, false).await
}

/// Writes `piece`, its length, marked `MORE` if `more`, and then its bytes.
async fn write_piece<S: AsyncWrite + Unpin>(stream: &mut S, piece: &[u8], more: bool) -> io::Result<()> {
    let len = u32::try_from(piece.len()).map_err(|_| io::Error::other("a frame too long"))?;
    let word = if more { len | MORE } else { len };
    stream.write_all(&word.to_le_bytes()).await?;
    stream.write_all(piece).await?;
    stream.flush().await
}

/// Reads a frame, its length and then its bytes. They are read as they
/// arrive, `RESERVED` of them reserved at first. A length marked `MORE`
/// is past `MAX_FRAME`, and refused.
pub(in crate::replication) async fn read_frame<S: AsyncRead + Unpin>(stream: &mut S) -> io::Result<Vec<u8>> {
    let word = read_word(stream).await?;
    read_body(stream, word).await
}

/// \[DESIGN\] Reads a piece, and whether more of its message follow
/// (RULES.md D3304).
async fn read_piece<S: AsyncRead + Unpin>(stream: &mut S) -> io::Result<(Vec<u8>, bool)> {
    let word = read_word(stream).await?;
    let more = word & MORE != 0;
    Ok((read_body(stream, word & !MORE).await?, more))
}

/// Reads a length word.
async fn read_word<S: AsyncRead + Unpin>(stream: &mut S) -> io::Result<u32> {
    let mut len = [0_u8; 4];
    stream.read_exact(&mut len).await?;
    Ok(u32::from_le_bytes(len))
}

/// Reads the `len` bytes of a frame, refused past `MAX_FRAME`.
async fn read_body<S: AsyncRead + Unpin>(stream: &mut S, len: u32) -> io::Result<Vec<u8>> {
    let len = usize::try_from(len).unwrap_or(usize::MAX);
    if len > MAX_FRAME {
        return Err(io::Error::other(format!("a frame of {len} bytes, past {MAX_FRAME}")));
    }
    let mut frame = Vec::with_capacity(len.min(RESERVED));
    let wanted = u64::try_from(len).unwrap_or(u64::MAX);
    (&mut *stream).take(wanted).read_to_end(&mut frame).await?;
    if frame.len() < len {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(frame)
}

/// \[DESIGN\] What a reader holds of a message read in pieces, its bytes
/// counted until it is whole or the connection ends (RULES.md D3304).
pub(in crate::replication) struct Pieces<'a> {
    partial: Vec<u8>,
    counter: &'a Counter,
    /// The bytes of a message it may hold, past which a piece fails the
    /// read, if bounded (RULES.md D3309, D3921).
    most: Option<usize>,
}

impl<'a> Pieces<'a> {
    /// None held yet, what is held counted in `counter`.
    pub(in crate::replication) fn new(counter: &'a Counter) -> Pieces<'a> {
        Pieces { partial: Vec::new(), counter, most: None }
    }

    /// \[DESIGN\] None held yet, what is held counted in `counter`, and no
    /// more than `most` bytes of a message held. A piece that would take it
    /// past fails the read, and its link ends, what was held let go
    /// (RULES.md D3309, D3921).
    pub(in crate::replication) fn within(counter: &'a Counter, most: usize) -> Pieces<'a> {
        Pieces { partial: Vec::new(), counter, most: Some(most) }
    }

    /// The next message or heartbeat read from `stream`, whole.
    ///
    /// # Errors
    ///
    /// A read's, or one for a message past `MAX_MESSAGE`.
    pub(in crate::replication) async fn next<S: AsyncRead + Unpin>(&mut self, stream: &mut S) -> io::Result<Vec<u8>> {
        loop {
            let (piece, more) = read_piece(stream).await?;
            if let Some(whole) = self.took(piece, more)? {
                return Ok(whole);
            }
        }
    }

    /// Takes `piece`, giving the message it ends, if any. A heartbeat
    /// between pieces is given as itself, what is held kept.
    fn took(&mut self, piece: Vec<u8>, more: bool) -> io::Result<Option<Vec<u8>>> {
        if !more && (piece.is_empty() || self.partial.is_empty()) {
            return Ok(Some(piece));
        }
        let len = self.partial.len().saturating_add(piece.len());
        if len > MAX_MESSAGE {
            return Err(io::Error::other(format!("a message of more than {len} bytes, past {MAX_MESSAGE}")));
        }
        if let Some(most) = self.most
            && len > most
        {
            return Err(io::Error::other(format!("a message held in pieces past {most} bytes, REPLICATION.LINK_BYTES")));
        }
        self.counter.add(piece.len());
        if self.partial.is_empty() {
            self.partial = piece;
        } else {
            self.partial.extend_from_slice(&piece);
        }
        if more {
            return Ok(None);
        }
        self.counter.sub(self.partial.len());
        Ok(Some(std::mem::take(&mut self.partial)))
    }
}

impl Drop for Pieces<'_> {
    /// What was held of a message no more counted, as its connection ended.
    fn drop(&mut self) {
        self.counter.sub(self.partial.len());
    }
}

/// The host and port of `address`, as `host:port`.
pub(in crate::replication) fn host_and_port(address: &str) -> Result<(String, u16)> {
    let (host, port) = address.rsplit_once(':').ok_or_else(|| refused(&format!("{address} is not host:port")))?;
    let port = port.parse::<u16>().map_err(|_| refused(&format!("{address} is not host:port")))?;
    Ok((host.trim().to_owned(), port))
}

/// What `connecting` makes of a connection to `address`, given `attempt`
/// to do so.
pub(in crate::replication) async fn within<T>(
    attempt: Duration,
    address: &str,
    connecting: impl Future<Output = io::Result<T>>,
) -> std::result::Result<T, String> {
    tokio::time::timeout(attempt, connecting)
        .await
        .map_err(|_| format!("{address}: no answer within {attempt:?}"))?
        .map_err(|e| format!("{address}: {e}"))
}

#[cfg(test)]
mod tests;
