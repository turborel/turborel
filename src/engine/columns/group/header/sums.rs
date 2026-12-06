//! \[DESIGN\] (RULES.md D4020) The sums of a group's chunks of exact
//! numbers, as its header ends with them, and a column's sum as its
//! summary holds it in a table's directory. A group read back from its
//! header, as a load's group is redone from its log record, so has the
//! sums it was written with, and its summary is what it was.

use super::{Group, Reader, SUMMED, Zone, corrupt, count32, put_u32};
use crate::error::Result;
use crate::value::Decimal;

/// Bytes of a sum's units.
const UNITS_BYTES: usize = 16;

/// Appends `sum`, a flag of 1 and its units and scale if known, else a
/// flag of 0.
pub(super) fn put_sum(out: &mut Vec<u8>, sum: Option<Decimal>) {
    match sum {
        Some(d) => {
            out.push(1);
            out.extend_from_slice(&d.units.to_le_bytes());
            put_u32(out, d.scale);
        }
        None => out.push(0),
    }
}

/// The columns of `group` some chunk of which has its sum known, each
/// with its chunks, in order.
fn summed_of(group: &Group) -> Vec<(usize, &[Zone])> {
    group
        .columns
        .iter()
        .enumerate()
        .filter_map(|(c, zones)| zones.as_deref().map(|z| (c, z)))
        .filter(|(_, z)| z.iter().any(|z| z.sum.is_some()))
        .collect()
}

/// The bit `SUMMED` if `group` has a chunk whose sum is known, else 0.
pub(super) fn summed_bit(group: &Group) -> u8 {
    if summed_of(group).is_empty() { 0 } else { SUMMED }
}

/// Appends the sums of the chunks of `group`, if it knows any. That is how
/// many columns, then for each its place, how many chunks, and each
/// chunk's sum as `put_sum` writes it. Its layout byte says they follow
/// (its bit `SUMMED`). A group that knows none has neither the bit nor
/// the section.
///
/// # Errors
///
/// SQLCODE -900 if a count is too large.
pub(super) fn put_sums(out: &mut Vec<u8>, group: &Group) -> Result<()> {
    let summed = summed_of(group);
    if summed.is_empty() {
        return Ok(());
    }
    put_u32(out, count32(summed.len())?);
    for (column, zones) in summed {
        put_u32(out, count32(column)?);
        put_u32(out, count32(zones.len())?);
        for zone in zones {
            put_sum(out, zone.sum);
        }
    }
    Ok(())
}

impl Reader<'_> {
    /// A sum as `put_sum` writes it.
    pub(super) fn sum(&mut self) -> Result<Option<Decimal>> {
        match self.byte()? {
            0 => Ok(None),
            1 => {
                let units = <[u8; UNITS_BYTES]>::try_from(self.take(UNITS_BYTES)?).map_err(|_| corrupt("a sum is short"))?;
                Ok(Some(Decimal::new(i128::from_le_bytes(units), self.u32()?)))
            }
            _ => Err(corrupt("a sum is of another format")),
        }
    }

    /// The sums a header ends with if its layout says they `follow`, each
    /// put in its chunk among `columns`. Those of a column the header was
    /// read without (RULES.md D1173) are passed over.
    pub(super) fn sums(&mut self, columns: &mut [Option<Vec<Zone>>], follow: bool) -> Result<()> {
        if !follow {
            return Ok(());
        }
        for _ in 0..self.count()? {
            let (column, count) = (self.count()?, self.count()?);
            let sums = (0..count).map(|_| self.sum()).collect::<Result<Vec<_>>>()?;
            let Some(zones) = columns.get_mut(column).ok_or_else(|| corrupt("a sum is of no column"))? else { continue };
            if zones.len() != count {
                return Err(corrupt("a column's sums are not its chunks'"));
            }
            for (zone, sum) in zones.iter_mut().zip(sums) {
                zone.sum = sum;
            }
        }
        Ok(())
    }
}
