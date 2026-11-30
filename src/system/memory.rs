//! \[EXTENSION\] [ISO/IEC 9075:1992 §21.1]
//! INFORMATION_SCHEMA.MEMORY_RESERVATIONS shows what holds the memory
//! budget's reservations, and their bytes (RULES.md D38). It is an object
//! "associated with INFORMATION_SCHEMA" this implementation adds. The
//! holders are the buffer pools, plug-ins' caches, and the spill areas of
//! the statements spilling. Only the database's owner sees the rows,
//! because a spill area tells what others' statements do.

use super::{Seen, SystemTable, count, counted, cut_at, text_column};
use crate::catalog::ColumnDesc;
use crate::error::Result;
use crate::storage::Row;

/// \[DESIGN\] The longest description of what holds a reservation shown.
const OWNER_LENGTH: u32 = 128;

/// \[EXTENSION\] INFORMATION_SCHEMA.MEMORY_RESERVATIONS.
pub(super) struct MemoryReservations;

impl SystemTable for MemoryReservations {
    fn name(&self) -> &'static str {
        "MEMORY_RESERVATIONS"
    }

    fn columns(&self) -> Vec<ColumnDesc> {
        vec![text_column(("RESERVED_BY", OWNER_LENGTH), true), counted("BYTES", true)]
    }

    fn rows(&self, seen: &Seen<'_>) -> Result<Vec<Row>> {
        if !seen.is_owner() {
            return Ok(Vec::new());
        }
        let reservations = seen.state.memory.reservations();
        Ok(reservations
            .iter()
            .map(|(what, bytes)| vec![cut_at(what, OWNER_LENGTH), count(i128::try_from(*bytes).unwrap_or(i128::MAX))])
            .collect())
    }
}
