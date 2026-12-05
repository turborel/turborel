//! \[EXTENSION\] A prepared query's cursor opened scrollable, with `scroll`
//! (RULES.md D3533). Execute opens it before its first row and sends its
//! rows from there. A Fetch moves it first as its orientation says, to the
//! first row it sends, and then sends each next [ISO/IEC 9075:1992 §13.3].
//! Its Complete says a move found no row, before the first or after the
//! last, and counts the rows that request sent. It stays open past its
//! last row, and after a failed Fetch, which leaves it where it was
//! \[GR7\], until Close or its transaction's end. So a request that ends
//! the transaction with it ends it at its Close (`Held::ends`).

use turborel::binder::OutColumn;
use turborel::db::{Cursor, Orientation, Scrolled, Session};
use turborel::error::{Code, Result, SqlError};
use turborel::storage::Row;
use turborel_protocol::{Reply, row_size};

use super::{At, Cut, Ended, Held, Open, Outgoing};

/// The rows of a cursor open between requests.
pub(super) enum Reading {
    /// Read forward, each row once, as a cursor of the protocol's first
    /// form.
    Forward(Cursor),
    /// \[EXTENSION\] Moved by any orientation (RULES.md D3533).
    Scrolled(Scrolled),
}

impl Reading {
    /// The columns of its rows.
    pub(super) fn columns(&self) -> &[OutColumn] {
        match self {
            Reading::Forward(cursor) => &cursor.columns,
            Reading::Scrolled(scrolled) => scrolled.columns(),
        }
    }

    /// The row it moves to as `to` says, none for no data. A cursor read
    /// forward moves NEXT alone, which its caller has seen to.
    pub(super) fn fetch(&mut self, to: Orientation) -> Result<Option<Row>> {
        match self {
            Reading::Forward(cursor) => cursor.fetch(),
            Reading::Scrolled(scrolled) => scrolled.fetch(to),
        }
    }

    /// Whether its transaction ended, which closed it (RULES.md D3680).
    pub(super) fn ended(&self) -> bool {
        match self {
            Reading::Forward(cursor) => cursor.ended(),
            Reading::Scrolled(scrolled) => scrolled.ended(),
        }
    }

    /// Whether it is scrollable.
    pub(super) fn scrolls(&self) -> bool {
        matches!(self, Reading::Scrolled(_))
    }
}

/// [ISO/IEC 9075:1992 §13.3 SR3] A Fetch of an orientation other than
/// NEXT, of a cursor not scrollable.
fn not_scrollable() -> SqlError {
    SqlError::new(Code::SyntaxRule, "[ISO/IEC 9075:1992 §13.3 SR3] the cursor is not scrollable: it fetches NEXT alone")
}

impl Held {
    /// `cursor`, just opened of the session, as an open cursor reads it,
    /// scrollable if `scroll`.
    pub(super) fn reading(&self, cursor: Cursor, scroll: bool) -> Result<Reading> {
        if scroll { self.session.scrollable(cursor).map(Reading::Scrolled) } else { Ok(Reading::Forward(cursor)) }
    }

    /// [ISO/IEC 9075:1992 §17.15] At most `rows` rows of `open`, the cursor
    /// `at`, sent from where `to` moves it first. A cursor not scrollable
    /// moves NEXT alone, and is kept open as it was if asked otherwise
    /// (SQLSTATE 42000). One that is stays open whatever the request did
    /// (RULES.md D3533).
    pub(super) fn moved(
        &mut self,
        at: At,
        mut open: Open,
        (rows, to): (u32, Orientation),
        out: &mut Outgoing<'_>,
    ) -> std::result::Result<Option<Reply>, Cut> {
        if !open.cursor.scrolls() {
            if to != Orientation::Next {
                self.cursors.insert(at, open);
                return Err(Cut::Failed(not_scrollable()));
            }
            return self.sent(at, open, (rows, out));
        }
        let ended = send_scrolled(&self.session, &mut open, (rows, to), out);
        self.cursors.insert(at, open);
        ended.map(|ended| Some(ended.reply()))
    }
}

/// Gathers at most `limit` rows of `open`, a scrollable cursor, all if 0,
/// the first where `to` moves it and each after it the next. They are sent
/// ahead in batches of about `out`'s bytes, each large object placed for
/// `session` (`native/lobs.rs`). It has more while the last move found a
/// row.
fn send_scrolled(
    session: &Session,
    open: &mut Open,
    (limit, to): (u32, Orientation),
    out: &mut Outgoing<'_>,
) -> std::result::Result<Ended, Cut> {
    let limit = if limit == 0 { usize::MAX } else { usize::try_from(limit).unwrap_or(usize::MAX) };
    let (mut sent, mut rows, mut bytes, mut step): (usize, Vec<Row>, usize, Orientation) = (0, Vec::new(), 0, to);
    while sent < limit {
        let Some(row) = open.cursor.fetch(step).map_err(Cut::Failed)? else {
            out.rows(&mut rows);
            return Ok(Ended::Done(u64::try_from(sent).unwrap_or(u64::MAX), sent > 0, open.warning));
        };
        step = Orientation::Next;
        sent = sent.saturating_add(1);
        open.sent = open.sent.saturating_add(1);
        let row = super::super::lobs::placed_row(session, row, out.inline, &mut out.located).map_err(Cut::Failed)?;
        bytes = bytes.saturating_add(row_size(&row));
        rows.push(row);
        if bytes >= out.batch {
            out.rows(&mut rows);
            out.send()?;
            bytes = 0;
        }
    }
    out.rows(&mut rows);
    Ok(Ended::More)
}
