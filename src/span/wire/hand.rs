//! \[EXTENSION\] (RULES.md D3789) The messages of a hand-off, which the
//! writer of the range giving keys sends to the writer of the range
//! taking them, or of a range next to either, on a range link of their
//! own. Each is the kind hand, a mark of what it asks, then its body. Each
//! is answered done, failed, or handed with the bytes it asked for.
//!
//! ```text
//! hand (15):     what u8, then
//!   1 begin:     an open's body: a branch of the hand-off, which writes
//!                the keys handed whatever the range's bounds
//!   2 bounds:    (nothing) asks the range's bounds
//!   3 set:       bounds (`span/bounds.rs`) the range takes as its own
//!   4 adopt:     the catalog the range takes, bytes
//!   5 close:     the longest wait in milliseconds u64: closes the
//!                range's bounds lock until open, or the link closes
//!   6 open:      (nothing) opens it again
//!   7 neighbour: the range it names below or above u64 | the one it
//!                names in its place u64
//!   8 give:      the range given keys u64 | the keys: runs the hand-off
//!                at the writer of the range giving them
//!   9 catalog:   (nothing) asks the fingerprint of the range's catalog,
//!                answered handed with it, u64 (RULES.md D4241)
//! handed (28):   bytes: the range's bounds, empty for none
//! ```

use super::{HAND, HANDED, Open, open, put_open_body};
use crate::bytes::{Put, Reader};
use crate::error::Result;
use crate::span::bounds::{keys, put_keys};
use crate::span::{Bounds, Interval};

/// \[EXTENSION\] What a hand-off asks of a range's writer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hand {
    /// Begins a branch of the hand-off.
    Begin(Open),
    /// Asks the range's bounds.
    Bounds,
    /// Gives the range these bounds.
    Set(Bounds),
    /// Gives the range this catalog.
    Adopt(Vec<u8>),
    /// Closes the range's bounds lock, waiting up to these milliseconds.
    Close(u64),
    /// Opens it again.
    Open,
    /// The range names the second range next to it in place of the first.
    Neighbour(u64, u64),
    /// The range gives the keys to the range named.
    Give(u64, Interval),
    /// Asks the fingerprint of the range's catalog.
    Catalog,
}

/// The marks of what a hand-off asks.
const BEGIN: u8 = 1;
const BOUNDS: u8 = 2;
const SET: u8 = 3;
const ADOPT: u8 = 4;
const CLOSE: u8 = 5;
const OPEN_AGAIN: u8 = 6;
const NEIGHBOUR: u8 = 7;
const GIVE: u8 = 8;
const CATALOG: u8 = 9;

/// Writes `hand` as a message.
pub(super) fn put_hand(out: &mut Vec<u8>, hand: &Hand) {
    out.put_u8(HAND);
    match hand {
        Hand::Begin(open) => {
            out.put_u8(BEGIN);
            put_open_body(out, open);
        }
        Hand::Bounds => out.put_u8(BOUNDS),
        Hand::Set(bounds) => {
            out.put_u8(SET);
            bounds.put(out);
        }
        Hand::Adopt(catalog) => {
            out.put_u8(ADOPT);
            out.put_bytes(catalog);
        }
        Hand::Close(wait) => {
            out.put_u8(CLOSE);
            out.put_u64(*wait);
        }
        Hand::Open => out.put_u8(OPEN_AGAIN),
        Hand::Neighbour(was, now) => {
            out.put_u8(NEIGHBOUR);
            out.put_u64(*was);
            out.put_u64(*now);
        }
        Hand::Give(to, handed) => {
            out.put_u8(GIVE);
            out.put_u64(*to);
            put_keys(out, handed);
        }
        Hand::Catalog => out.put_u8(CATALOG),
    }
}

/// The hand-off's message `put_hand` wrote, after its kind.
pub(super) fn hand(r: &mut Reader<'_>) -> Result<Hand> {
    Ok(match r.u8()? {
        BEGIN => Hand::Begin(open(r)?),
        BOUNDS => Hand::Bounds,
        SET => Hand::Set(Bounds::get(r)?),
        ADOPT => Hand::Adopt(r.bytes()?.to_vec()),
        CLOSE => Hand::Close(r.u64()?),
        OPEN_AGAIN => Hand::Open,
        NEIGHBOUR => Hand::Neighbour(r.u64()?, r.u64()?),
        GIVE => Hand::Give(r.u64()?, keys(r)?),
        CATALOG => Hand::Catalog,
        other => return Err(r.corrupt(&format!("no message of a hand-off is marked {other}"))),
    })
}

/// Writes a handed message of `bytes`.
pub(super) fn put_handed(out: &mut Vec<u8>, bytes: &[u8]) {
    out.put_u8(HANDED);
    out.put_bytes(bytes);
}
