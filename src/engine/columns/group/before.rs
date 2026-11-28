//! \[DESIGN\] (RULES.md D1342) For tests alone: chunks of a group written
//! again as a build before D1342 wrote them, each holding a table of
//! symbols of its own, of 64 symbols at most, so a group written before,
//! and one that mixes such chunks with chunks coded by its table, are
//! read by the code that reads groups now. No build writes a chunk so
//! any more, and a database kept from an older build cannot be kept as a
//! fixture: formats change in place while their versions stay 1, so a
//! stored copy would stop opening with the next change of any of them.

use super::{Group, Pages, Seal, corrupt};
use crate::engine::columns::Fields;
use crate::error::Result;
use crate::value::{DataType, Value};

impl Group {
    /// Writes again, on the pages they are on, the chunks of column
    /// `column`, of type `t`, that `which` picks by their place among the
    /// column's, each as a chunk was written before RULES.md D1342: of
    /// texts coded by symbols, a table of its own in the chunk. `values`
    /// are the column's, every row's. The group's header, and the table
    /// it holds of the column, stay as they were.
    ///
    /// # Errors
    ///
    /// The pages'; SQLCODE -916 if the group is of the hybrid layout,
    /// whose chunks share pages.
    pub(in crate::engine::columns) fn write_before<S: Seal>(
        &self,
        pages: &Pages<'_, S>,
        (column, t): (usize, &DataType),
        values: &[Value],
        which: impl Fn(usize) -> bool,
    ) -> Result<()> {
        let fields = Fields::of(t, values.iter())?;
        let zones = self.zones(column)?.unwrap_or_default();
        for (_, zone) in zones.iter().enumerate().filter(|(n, _)| which(*n)) {
            if zone.run.len != 0 {
                return Err(corrupt("a chunk of the hybrid layout is not written again alone"));
            }
            let (from, count) = (usize::try_from(zone.run.first).unwrap_or(usize::MAX), usize::try_from(zone.run.rows).unwrap_or(0));
            let chunk = fields.before(t, from, (count, pages.compress))?;
            let mut held = pages.pool.write(pages.file, zone.run.page)?;
            *held = pages.sealing.seal(zone.run.page.0, &chunk)?;
        }
        Ok(())
    }
}
