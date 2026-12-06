//! \[DESIGN\] (RULES.md D3892, D44) Where a reader of rows a row at a time
//! looks for a cancel of its statement. It glances at the stop before and
//! after each row, reading its flags and writing nothing (`Stop::glance`),
//! so a cancel is seen at the row it comes in, as before. It reads the clock
//! for the statement's deadline at the first row of each window and once
//! every `LOOK_EVERY` rows, where every look read a shared count and the
//! clock once every sixty-four looks.

use super::Stop;
use crate::error::Result;

/// \[DESIGN\] (RULES.md D3892) The rows read between two readings of the
/// clock for a deadline. A reading costs about 25 ns and a row read in the
/// pool a few hundred, so one in sixteen rows costs under 2 ns a row, below
/// a run's spread. A deadline is then passed by at most sixteen rows' time
/// before it is seen: some microseconds in the pool, sixteen reads of disk
/// at worst, about a millisecond of a solid state drive, the unit
/// STATEMENT.TIMEOUT_MS is set in. That is half the thirty-two rows of the
/// looks before (`CLOCK_EVERY` looks, two a row), so no deadline is seen
/// later than it was, however much a row costs. A cancel does not wait on
/// it, being seen at each row.
pub(crate) const LOOK_EVERY: u32 = 16;

/// Where one reader reads the clock, the rows left before it reads it next
/// and the window it last read it in.
#[derive(Debug, Default)]
pub(crate) struct Looks {
    left: u32,
    seen: u64,
}

impl Looks {
    /// Looks at `stop`, if any, before a row is read. It reads the clock at
    /// the first row of each window and once every `LOOK_EVERY` rows, and
    /// otherwise glances.
    ///
    /// # Errors
    ///
    /// SQLCODE -920 if the statement was canceled or is past its deadline.
    pub(crate) fn look(&mut self, stop: Option<&Stop>) -> Result<()> {
        let Some(stop) = stop else { return Ok(()) };
        let window = stop.generation();
        if self.left == 0 || window != self.seen {
            (self.left, self.seen) = (LOOK_EVERY.saturating_sub(1), window);
            return stop.check_now();
        }
        self.left = self.left.saturating_sub(1);
        stop.glance()
    }

    /// Glances at `stop`, if any, after a row is read, or the rows' end,
    /// so no row is taken and no statement ends past a cancel.
    ///
    /// # Errors
    ///
    /// As `look`.
    pub(crate) fn read(stop: Option<&Stop>) -> Result<()> {
        stop.map_or(Ok(()), Stop::glance)
    }
}

// Unit tests of when a reader reads the clock (RULES.md R-TEST-1, R-TEST-8).
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D3892, D44 a reader sees a cancel at the
    /// row it comes in, before or after it is read, and a deadline at its
    /// window's first row and within `LOOK_EVERY` rows.
    ///
    /// MC/DC of `self.left == 0 || window != self.seen`: a row with none
    /// left in the same window (the clock read by the count alone), a row
    /// with some left in a new window (read by the window alone), and a row
    /// with some left in the same window (a glance).
    #[test]
    fn a_reader_sees_a_cancel_at_once_and_a_deadline_within_its_rows() {
        let stop = Stop::default();
        let first = stop.window();
        let mut looks = Looks::default();
        assert!(looks.look(Some(&stop)).is_ok() && Looks::read(Some(&stop)).is_ok(), "a row read, nothing canceled");
        stop.cancel();
        assert!(Looks::read(Some(&stop)).is_err(), "a cancel as a row is read is seen once it is");
        assert!(looks.look(Some(&stop)).is_err(), "and before the next");
        drop(first);
        // A deadline already passed, seen only where the clock is read.
        stop.set_timeout(1);
        let late = stop.window();
        std::thread::sleep(std::time::Duration::from_millis(5));
        let mut fresh = Looks { left: 3, seen: stop.generation().wrapping_add(1) };
        assert!(fresh.look(Some(&stop)).is_err(), "the window alone reads the clock");
        drop(late);
        let _next = stop.window();
        std::thread::sleep(std::time::Duration::from_millis(5));
        let mut within = Looks { left: 3, seen: stop.generation() };
        assert!(within.look(Some(&stop)).is_ok(), "neither, a glance, the clock unread");
        let seen = (1..=LOOK_EVERY).find(|_| within.look(Some(&stop)).is_err());
        assert_eq!(seen, Some(3), "the count alone reads it, the rows left gone");
        assert!(Looks::default().look(None).is_ok() && Looks::read(None).is_ok(), "no stop, nothing looked at");
    }
}
