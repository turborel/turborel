//! The records a service link's messages carry, an APPEND's, each its
//! bytes, and those a READ is answered with, through where the log is
//! committed and each record at its position.

use turborel::bytes::{Put, Reader};
use turborel::error::Result;

use super::Answer;
use crate::Lsn;

/// Writes the records read, through where the log is committed and each
/// record.
pub(super) fn put_records(out: &mut Vec<u8>, committed: Lsn, records: &[(Lsn, Vec<u8>)]) -> Result<()> {
    out.put_u64(committed.0);
    out.put_u32(turborel::bytes::count_of(records.len()));
    for (at, record) in records {
        out.put_u64(at.0);
        out.put_counted(record)?;
    }
    Ok(())
}

/// The records read `r` holds next.
pub(super) fn read_records(r: &mut Reader<'_>) -> Result<Answer> {
    let committed = Lsn(r.u64()?);
    let count = r.u32()?;
    let records = (0..count).map(|_| -> Result<(Lsn, Vec<u8>)> { Ok((Lsn(r.u64()?), r.bytes()?.to_vec())) }).collect::<Result<_>>()?;
    Ok(Answer::Records { committed, records })
}

/// The records `r` holds next, their count and then each.
pub(super) fn records(r: &mut Reader<'_>) -> Result<Vec<Vec<u8>>> {
    let count = r.u32()?;
    (0..count).map(|_| r.bytes().map(<[u8]>::to_vec)).collect()
}
