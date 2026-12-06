//! \[EXTENSION\] What the writer of a range giving keys asks of another
//! range's writer during a hand-off (RULES.md D3789), on a range link of
//! its own (`span/wire/hand.rs`): its bounds and catalog, its bounds or
//! catalog set, its bounds lock closed and opened, a neighbour renamed,
//! or a hand-off run there.

use std::time::Duration;

use crate::bytes::Reader;
use crate::error::Result;
use crate::span::branches::lost;
use crate::span::wire::{Hand, Message};
use crate::span::{Bounds, BranchLink, Interval, Ranger};
use crate::value::types::TypeRegistry;

/// \[DESIGN\] How long a wait for an answer lasts between two looks at
/// the link. A link lost is told by the link itself.
const LOOK: Duration = Duration::from_millis(100);

/// \[EXTENSION\] A link to another range's writer for a hand-off.
pub(super) struct Control {
    link: Box<dyn BranchLink>,
    types: TypeRegistry,
}

impl Control {
    /// A link to the writer of `range`.
    ///
    /// # Errors
    ///
    /// SQLCODE -919 if no writer of it can be reached.
    pub(super) fn open(ranger: &dyn Ranger, range: u64, types: TypeRegistry) -> Result<Control> {
        Ok(Control { link: ranger.open(range)?, types })
    }

    /// Sends `hand` and gives its answer, done or handed.
    ///
    /// # Errors
    ///
    /// The error the writer answers with. SQLCODE -919 if the link is
    /// lost or the answer is no answer to it.
    fn ask(&self, hand: Hand) -> Result<Message> {
        self.link.send(Message::Hand(hand).encode())?;
        loop {
            let Some(bytes) = self.link.recv(LOOK)? else { continue };
            return match Message::decode(&bytes, &self.types)? {
                Message::Failed(e) => Err(e),
                answer @ (Message::Done(_) | Message::Handed(_)) => Ok(answer),
                other => Err(lost(&format!("a hand-off was answered with {other:?}"))),
            };
        }
    }

    /// The bytes a handed answer to `hand` carries.
    ///
    /// # Errors
    ///
    /// As `ask`.
    fn handed(&self, hand: Hand) -> Result<Vec<u8>> {
        match self.ask(hand)? {
            Message::Handed(bytes) => Ok(bytes),
            other => Err(lost(&format!("a hand-off asked bytes and was answered with {other:?}"))),
        }
    }

    /// The range's bounds, none if it was never given any.
    ///
    /// # Errors
    ///
    /// As `ask`; SQLCODE -916 if the bounds are malformed.
    pub(super) fn bounds(&self) -> Result<Option<Bounds>> {
        let bytes = self.handed(Hand::Bounds)?;
        if bytes.is_empty() {
            return Ok(None);
        }
        let mut r = Reader::received(&bytes, "range's bounds");
        let bounds = Bounds::get(&mut r)?;
        r.finish()?;
        Ok(Some(bounds))
    }

    /// The range's catalog (`Database::catalog_image`).
    ///
    /// # Errors
    ///
    /// As `ask`.
    pub(super) fn catalog(&self) -> Result<Vec<u8>> {
        self.handed(Hand::Catalog)
    }

    /// Gives the range `bounds`.
    ///
    /// # Errors
    ///
    /// As `ask`.
    pub(super) fn set(&self, bounds: Bounds) -> Result<()> {
        self.ask(Hand::Set(bounds)).map(drop)
    }

    /// Gives the range `catalog`, another range's.
    ///
    /// # Errors
    ///
    /// As `ask`.
    pub(super) fn adopt(&self, catalog: Vec<u8>) -> Result<()> {
        self.ask(Hand::Adopt(catalog)).map(drop)
    }

    /// Closes the range's bounds lock, waiting up to `wait`, until `reopen`
    /// or the link closes.
    ///
    /// # Errors
    ///
    /// As `ask`; SQLCODE -911 if it could not close within `wait`.
    pub(super) fn close(&self, wait: Duration) -> Result<()> {
        self.ask(Hand::Close(u64::try_from(wait.as_millis()).unwrap_or(u64::MAX))).map(drop)
    }

    /// Opens the range's bounds lock again.
    ///
    /// # Errors
    ///
    /// As `ask`.
    pub(super) fn reopen(&self) -> Result<()> {
        self.ask(Hand::Open).map(drop)
    }

    /// Has the range name `now` next to it in place of `was`.
    ///
    /// # Errors
    ///
    /// As `ask`.
    pub(super) fn neighbour(&self, was: u64, now: u64) -> Result<()> {
        self.ask(Hand::Neighbour(was, now)).map(drop)
    }

    /// Has the range give `keys` to `to`, a hand-off run at its writer.
    ///
    /// # Errors
    ///
    /// As `ask`; the hand-off's.
    pub(super) fn give(&self, to: u64, keys: Interval) -> Result<()> {
        self.ask(Hand::Give(to, keys)).map(drop)
    }
}
