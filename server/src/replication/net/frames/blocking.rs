//! \[DESIGN\] A service link's messages on a blocking stream, its client's
//! side, in the pieces of a link between nodes (RULES.md D3102, D3304). A
//! node answers on its async side (`Pieces`, `write_message`).

use std::io::{self, Read, Write};

use super::{MAX_FRAME, MAX_MESSAGE, MORE, PIECE};

/// \[DESIGN\] Writes `message`, as one frame if it is within `PIECE`, and
/// otherwise as pieces of `PIECE` bytes, each but the last marked `MORE`.
pub(in crate::replication) fn write_message_blocking<S: Write + ?Sized>(stream: &mut S, message: &[u8]) -> io::Result<()> {
    write_pieces_blocking(stream, message, PIECE)
}

/// Writes `message` as `write_message_blocking` does, in pieces of `piece`
/// bytes at most, which a test makes small.
pub(in crate::replication) fn write_pieces_blocking<S: Write + ?Sized>(stream: &mut S, message: &[u8], piece: usize) -> io::Result<()> {
    if message.len() > MAX_MESSAGE {
        return Err(io::Error::other(format!("a message of {} bytes, past {MAX_MESSAGE}", message.len())));
    }
    let mut rest = message;
    while let Some((head, after)) = rest.split_at_checked(piece.clamp(1, PIECE)).filter(|(_, after)| !after.is_empty()) {
        write_piece(stream, head, true)?;
        rest = after;
    }
    write_piece(stream, rest, false)?;
    stream.flush()
}

/// Writes `piece`, its length, marked `MORE` if `more`, and then its bytes.
fn write_piece<S: Write + ?Sized>(stream: &mut S, piece: &[u8], more: bool) -> io::Result<()> {
    let len = u32::try_from(piece.len()).map_err(|_| io::Error::other("a frame too long"))?;
    let word = if more { len | MORE } else { len };
    stream.write_all(&word.to_le_bytes())?;
    stream.write_all(piece)
}

/// \[DESIGN\] Reads a message whole, its pieces joined as they arrive. A
/// piece past `MAX_FRAME`, or a message past `MAX_MESSAGE`, fails the read,
/// and so does a stream that ends before the last piece.
pub(in crate::replication) fn read_message_blocking<S: Read + ?Sized>(stream: &mut S) -> io::Result<Vec<u8>> {
    let mut whole = Vec::new();
    loop {
        let mut word = [0_u8; 4];
        stream.read_exact(&mut word)?;
        let word = u32::from_le_bytes(word);
        let len = usize::try_from(word & !MORE).unwrap_or(usize::MAX);
        if len > MAX_FRAME {
            return Err(io::Error::other(format!("a frame of {len} bytes, past {MAX_FRAME}")));
        }
        if whole.len().saturating_add(len) > MAX_MESSAGE {
            return Err(io::Error::other(format!("a message of more than {} bytes, past {MAX_MESSAGE}", whole.len())));
        }
        let start = whole.len();
        (&mut *stream).take(u64::try_from(len).unwrap_or(u64::MAX)).read_to_end(&mut whole)?;
        if whole.len().saturating_sub(start) < len {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if word & MORE == 0 {
            return Ok(whole);
        }
    }
}
