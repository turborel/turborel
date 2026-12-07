//! \[EXTENSION\] What a range's writer answers a hand-off (RULES.md D3789):
//! its bounds and catalog, its bounds or catalog set, its catalog's
//! fingerprint (RULES.md D4241), its bounds lock closed until opened again
//! or the link closes, a neighbour renamed, or a hand-off run here as the
//! range giving keys.

use std::time::Duration;

use crate::db::Database;
use crate::error::{Code, Result, SqlError};
use crate::span::BranchLink;
use crate::span::gate::Closed;
use crate::span::wire::{Hand, Message};
use crate::value::types::TypeRegistry;

impl Database {
    /// \[EXTENSION\] Answers `first`, then each message of a hand-off that
    /// follows it on `link`, until the link closes. A bounds lock it
    /// closed opens again as the link closes.
    ///
    /// # Errors
    ///
    /// SQLCODE -919 if the link is lost or a message is malformed. A
    /// message's own failure is sent back, and ends nothing.
    pub(in crate::db) fn serve_hand(&self, first: Hand, link: &dyn BranchLink, types: &TypeRegistry) -> Result<()> {
        let mut closed: Option<Closed> = None;
        let mut asked = Some(first);
        loop {
            let hand = match asked.take() {
                Some(hand) => hand,
                None => match super::super::served::next(link, types)? {
                    Some(Message::Hand(hand)) => hand,
                    Some(other) => {
                        let e = SqlError::new(Code::Connection, format!("[EXTENSION] RULES.md D3789: a hand-off was sent {other:?}"));
                        link.send(Message::Failed(e).encode())?;
                        continue;
                    }
                    None => return Ok(()),
                },
            };
            let answer = self.answer_hand(hand, &mut closed).unwrap_or_else(Message::Failed);
            link.send(answer.encode())?;
        }
    }

    /// The answer to `hand`, `closed` holding the range's bounds lock
    /// while it is closed.
    fn answer_hand(&self, hand: Hand, closed: &mut Option<Closed>) -> Result<Message> {
        match hand {
            Hand::Bounds => Ok(Message::Handed(self.resumed_bounds()?.map(|b| b.encode()).unwrap_or_default())),
            Hand::Set(bounds) => self.set_span_bounds(bounds).map(|()| Message::Done(0)),
            Hand::Adopt(catalog) => self.adopt_catalog(&catalog).map(|()| Message::Done(0)),
            Hand::Close(wait) => {
                let st = self.snapshot()?;
                let idle = || st.tx.branches.listed().is_empty();
                *closed = Some(st.jobs.ranging().gate().close(Duration::from_millis(wait), &idle)?);
                Ok(Message::Done(0))
            }
            Hand::Open => {
                *closed = None;
                Ok(Message::Done(0))
            }
            Hand::Neighbour(was, now) => self.renamed_neighbour(was, now).map(|()| Message::Done(0)),
            Hand::Give(to, keys) => self.give_keys(to, keys).map(|()| Message::Done(0)),
            Hand::Catalog => self.catalog_fingerprint().map(|f| Message::Handed(f.to_le_bytes().to_vec())),
            Hand::Begin(_) => Err(SqlError::new(Code::Connection, "[EXTENSION] RULES.md D3789: a hand-off's branch begins its own link")),
        }
    }

    /// Names `now` next to this range in place of `was`, below or above.
    ///
    /// # Errors
    ///
    /// The log's, as the bounds are logged.
    fn renamed_neighbour(&self, was: u64, now: u64) -> Result<()> {
        let Some(mut bounds) = self.span_bounds() else { return Ok(()) };
        if bounds.below != was && bounds.above != was {
            return Ok(());
        }
        if bounds.below == was {
            bounds.below = now;
        }
        if bounds.above == was {
            bounds.above = now;
        }
        self.set_span_bounds(bounds)
    }
}
