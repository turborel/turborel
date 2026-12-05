//! \[EXTENSION\] The hybrid clock of a range's writer (RULES.md D3779),
//! after Kulkarni, Demirbas, Madappa, Avva and Leone, "Logical Physical
//! Clocks", OPODIS 2014. A reading is the wall clock's time since the
//! clock's epoch, counted in steps of a few microseconds and shifted past
//! the bits that name the range, so no two ranges read alike, and it is
//! past every reading the node took or was told. A branch of a transaction over ranges reads it as it prepares,
//! and the transaction's global timestamp is the greatest of its branches'
//! readings, so a transaction that prepares on a range after another
//! applied there reads past that one's timestamp.
//!
//! ```text
//! reading:  counts of COUNT_MICROS since 2026-01-01 UTC << RANGE_BITS | range
//! ```

#[cfg(test)]
mod tests;

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::error::{Code, Result, SqlError};

/// \[DESIGN\] The bits of a reading below its wall clock's count that name
/// the range, so ranges numbered below 65 536 never read alike.
pub const RANGE_BITS: u32 = 16;
/// \[DESIGN\] The microseconds of one count of a reading's wall clock. With
/// `RANGE_BITS` below it a reading holds 2^48 counts, 142 years past the
/// clock's epoch. Readings within one count are told apart by the logical
/// step every reading takes past the last.
pub const COUNT_MICROS: u64 = 16;
/// \[DESIGN\] The step between two readings of one range.
const RANGE_SPAN: u64 = 1 << RANGE_BITS;
/// The bits of a reading that name the range.
const RANGE_MASK: u64 = RANGE_SPAN - 1;
/// \[EXTENSION\] The least range number a reading cannot name, so a range
/// of a spanning database is numbered below it.
pub const MOST_RANGES: u64 = RANGE_SPAN;
/// \[DESIGN\] The start of the clock's count, 2026-01-01 UTC in seconds
/// of the Unix epoch, as the ranges client's was.
pub const CLOCK_EPOCH: Duration = Duration::from_secs(1_767_225_600);

/// \[EXTENSION\] A range's hybrid clock.
#[derive(Debug)]
pub struct Hybrid {
    range: u64,
    last: AtomicU64,
}

impl Hybrid {
    /// \[EXTENSION\] The clock of `range`.
    ///
    /// # Errors
    ///
    /// SQLCODE -900 if `range` is `MOST_RANGES` or past it.
    pub fn new(range: u64) -> Result<Hybrid> {
        if range >= MOST_RANGES {
            return Err(SqlError::new(
                Code::Unsupported,
                format!("[EXTENSION] RULES.md D3779: range {range} is past the {MOST_RANGES} a spanning database's clocks name"),
            ));
        }
        Ok(Hybrid { range, last: AtomicU64::new(0) })
    }

    /// \[EXTENSION\] A reading, past every one taken or seen, the wall
    /// clock reading `since_epoch` past the clock's epoch.
    pub fn now(&self, since_epoch: Duration) -> u64 {
        let micros = u64::try_from(since_epoch.as_micros()).unwrap_or(u64::MAX);
        let counts = micros.checked_div(COUNT_MICROS).unwrap_or(micros);
        // A wall clock past what a reading holds reads as the greatest.
        let wall = (counts.checked_mul(RANGE_SPAN).unwrap_or(u64::MAX) & !RANGE_MASK) | self.range;
        let mut last = self.last.load(Ordering::Acquire);
        loop {
            let next = wall.max((last.saturating_add(RANGE_SPAN) & !RANGE_MASK) | self.range);
            match self.last.compare_exchange_weak(last, next, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => return next,
                Err(seen) => last = seen,
            }
        }
    }

    /// \[EXTENSION\] Notes a reading told, so every later one is past it.
    pub fn saw(&self, at: u64) {
        self.last.fetch_max(at, Ordering::AcqRel);
    }

    /// \[EXTENSION\] The last reading taken or seen.
    pub fn last(&self) -> u64 {
        self.last.load(Ordering::Acquire)
    }
}
