//! \[DESIGN\] (RULES.md D1342) For tests alone. It writes chunks of a
//! group again in the form used before D1342, each holding a table of
//! symbols of its own of at most 64 symbols. So the tests show that such a
//! group, and one that mixes such chunks with chunks coded by its table,
//! are still read. A stored database cannot serve as the fixture, because
//! formats change in place while their versions stay 1.

use super::{Group, Pages, Seal, corrupt};
use crate::engine::columns::Fields;
use crate::error::Result;
use crate::value::{DataType, Value};

impl Group {
    /// Writes again, on the pages they are on, the chunks of column
    /// `column`, of type `t`, that `which` picks by their place among the
    /// column's, each in the form used before RULES.md D1342, where a
    /// chunk of texts coded by symbols holds a table of its own. `values`
    /// are the column's, every row's. The group's header, and the table it
    /// holds of the column, stay as they were.
    ///
    /// # Errors
    ///
    /// The pages', and SQLCODE -916 if the group is of the hybrid layout,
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
