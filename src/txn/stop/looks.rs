//! \[DESIGN\] (RULES.md D3892, D44) Where a reader of rows a row at a time
//! looks for a cancel of its statement. A full look reads the stop's flags
//! and the clock, and is made before and after the first row of each
//! window of the statement, before one row in every `LOOK_EVERY`, and as
//! the rows end. Between
//! them a reader reads only the stop's generation, one word no other
//! thread writes but as a window opens, to learn whether it is in another
//! window. So a cancel or a deadline is seen within `LOOK_EVERY` rows, a
//! statement never ends past one, and a cursor's fetch of one row looks in
//! full as before.

use super::Stop;
use crate::error::Result;

/// \[DESIGN\] (RULES.md D3892) The rows read between two full looks for a
/// cancel. A row read by its id costs from a few hundred nanoseconds in the
/// pool to about a disk's read past it, and a full look about two clock
/// readings. Sixteen rows keep a full look's cost under a nanosecond a row
/// read in the pool, and bound the time to see a cancel or a deadline by
/// sixteen rows, well within the millisecond STATEMENT.TIMEOUT_MS is set
/// in, even of rows read from disk. It is half the rows between two
/// readings of the clock before (`CLOCK_EVERY` looks, two a row).
pub(crate) const LOOK_EVERY: u32 = 16;

/// Where one reader looks for a cancel, the rows left before its next full
/// look, the window it last looked in, and whether the row being read is
/// that window's first.
#[derive(Debug, Default)]
pub(crate) struct Looks {
    left: u32,
    seen: u64,
    first: bool,
}

impl Looks {
    /// Looks at `stop`, if any, before a row is read. It looks in full at
    /// the first row of each window and once every `LOOK_EVERY` rows.
    ///
    /// # Errors
    ///
    /// SQLCODE -920 if the statement was canceled or is past its deadline.
    pub(crate) fn look(&mut self, stop: Option<&Stop>) -> Result<()> {
        let Some(stop) = stop else { return Ok(()) };
        let window = stop.generation();
        let due = self.left == 0 || window != self.seen;
        if !due {
            self.left = self.left.saturating_sub(1);
            return Ok(());
        }
        self.first = window != self.seen;
        (self.left, self.seen) = (LOOK_EVERY.saturating_sub(1), window);
        stop.check_now()
    }

    /// Looks at `stop`, if any, in full after the first row of a window is
    /// read, so a cursor's fetch of one row canceled as it reads fails
    /// (RULES.md D44). After any other row it reads nothing.
    ///
    /// # Errors
    ///
    /// As `look`.
    pub(crate) fn read(&mut self, stop: Option<&Stop>) -> Result<()> {
        if !std::mem::take(&mut self.first) {
            return Ok(());
        }
        stop.map_or(Ok(()), Stop::check_now)
    }

    /// Looks at `stop`, if any, in full, as the rows end, so no statement
    /// ends past a cancel.
    ///
    /// # Errors
    ///
    /// As `look`.
    pub(crate) fn ended(stop: Option<&Stop>) -> Result<()> {
        stop.map_or(Ok(()), Stop::check_now)
    }
}

// Unit tests of when a reader looks in full (RULES.md R-TEST-1, R-TEST-8).
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D3892, D44 a reader sees a cancel within
    /// `LOOK_EVERY` rows of its window, before and after the first row of a
    /// new window at once, and as its rows end at once.
    ///
    /// MC/DC of `self.left == 0 || window != self.seen`: a row with none
    /// left in the same window (a full look by the count alone), a row with
    /// some left in a new window (a full look by the window alone), and a
    /// row with some left in the same window (no full look).
    #[test]
    fn a_reader_sees_a_cancel_within_its_rows_between_looks() {
        let stop = Stop::default();
        let first = stop.window();
        let mut looks = Looks::default();
        assert!(looks.look(Some(&stop)).is_ok(), "the first row looks in full and goes on");
        stop.cancel();
        assert!(looks.read(Some(&stop)).is_err(), "and looks in full again once it is read");
        assert!(looks.read(Some(&stop)).is_ok(), "a row past the first is not looked at once read");
        let seen = (1..=LOOK_EVERY).find(|_| looks.look(Some(&stop)).is_err());
        assert_eq!(seen, Some(LOOK_EVERY), "the count alone makes the next full look");
        assert!(Looks::ended(Some(&stop)).is_err(), "rows that end look in full");
        drop(first);
        let _next = stop.window();
        assert!(looks.look(Some(&stop)).is_ok(), "a new window is looked at in full, and is not canceled");
        let late = Stop::default();
        let _late_window = late.window();
        let mut fresh = Looks { left: 3, seen: late.generation().wrapping_add(1), first: false };
        late.cancel();
        assert!(fresh.look(Some(&late)).is_err(), "the window alone makes a full look");
        let mut within = Looks { left: 3, seen: late.generation(), first: false };
        assert!(within.look(Some(&late)).is_ok(), "neither, no full look");
        assert!(Looks::default().look(None).is_ok() && Looks::ended(None).is_ok(), "no stop, nothing looked at");
    }
}
