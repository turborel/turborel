//! \[DESIGN\] The fields many kinds of log record share (RULES.md D25): a time zone
//! displacement, a statement's CURRENT_TIMESTAMP, a table's name, and a
//! row change's table, generation, row id and images, as the format in
//! `record.rs` says.

use crate::bytes::{Put, Reader};
use crate::catalog::QualifiedName;
use crate::error::Result;
use crate::storage::{Row, RowId};
use crate::value::codec::put_row;
use crate::value::datetime::Now;

/// A time zone displacement, in minutes, as `put_i128` wrote it.
pub(in crate::log) fn zone(r: &mut Reader<'_>) -> Result<i16> {
    let minutes = r.i128()?;
    i16::try_from(minutes).map_err(|_| r.corrupt("a time zone displacement is out of range"))
}

/// Writes a statement's CURRENT_TIMESTAMP, its displacement and then its instant.
pub(in crate::log) fn put_now(out: &mut Vec<u8>, now: Now) {
    out.put_i128(i128::from(now.zone));
    out.put_i128(i128::from(now.utc));
}

/// What `put_now` wrote.
pub(in crate::log) fn now(r: &mut Reader<'_>) -> Result<Now> {
    let zone = zone(r)?;
    let utc = i64::try_from(r.i128()?).map_err(|_| r.corrupt("an instant is out of range"))?;
    Ok(Now { utc, zone })
}

/// Writes a row change's table, generation and row id, then its images.
pub(super) fn put_row_change(out: &mut Vec<u8>, (table, generation, row): (&QualifiedName, u32, RowId), images: &[&Row]) {
    put_table(out, table);
    out.put_u32(generation);
    out.put_u64(row);
    for image in images {
        put_row(out, image);
    }
}

/// Writes a table's name, its authorization identifier and then its identifier.
pub(in crate::log) fn put_table(out: &mut Vec<u8>, table: &QualifiedName) {
    out.put_str(&table.auth);
    out.put_str(&table.ident);
}

/// The table's name `put_table` wrote.
pub(in crate::log) fn table(r: &mut Reader<'_>) -> Result<QualifiedName> {
    Ok(QualifiedName { auth: r.str()?, ident: r.str()? })
}
