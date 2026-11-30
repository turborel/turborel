//! \[DESIGN\] (RULES.md D1324) What a pair's side holds, charged to the
//! grouping's grant as the morsels feed it.

use super::Waves;
use crate::error::Result;

impl Waves<'_> {
    /// \[DESIGN\] (RULES.md D1324) Charges what a pair's side holds more
    /// than it did to the grant. It returns whether the grant holds it, the
    /// first's partitions gone to the spill if it takes that. The side stays in
    /// memory, so past that the part gives way.
    ///
    /// # Errors
    ///
    /// As writing the partitions to the spill fails.
    pub(super) fn side_held(&mut self) -> Result<bool> {
        let more = self.grouping.side().map_or(0, |side| side.bytes().saturating_sub(self.side_bytes));
        self.side_bytes = self.side_bytes.saturating_add(more);
        Ok(more == 0 || self.limit.take(more) || (self.spilled_all()? && self.limit.held() <= self.limit.most()))
    }
}
