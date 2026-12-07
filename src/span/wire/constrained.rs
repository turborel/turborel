//! \[EXTENSION\] MATCH, the rows a constraint's check reads of another
//! range (RULES.md D3785), and NEXT, the values of a sequence generator
//! another range gives (RULES.md D3787). Each is answered with rows and
//! done, or away.

use super::{MATCH, Message, NEXT, keys, put_ids, put_keys, put_table, table};
use crate::bytes::{Put, Reader};
use crate::catalog::QualifiedName;
use crate::error::Result;
use crate::span::keys::Interval;
use crate::storage::Row;
use crate::value::codec::{put_row, row};

/// \[EXTENSION\] The rows a constraint's check asks of a range: those of
/// `table` among `keys` whose `columns` equal `values`, every row if it
/// names no column. Its reads are checked at commit at every isolation
/// level [ISO/IEC 9075:1992 §4.28], and need no privilege of the
/// branch's user, as a check reads what its user may not (RULES.md D3785).
#[derive(Debug, Clone)]
pub struct Matched {
    /// The table.
    pub table: QualifiedName,
    /// The keys it reads, all of which the range must hold.
    pub keys: Interval,
    /// The columns compared.
    pub columns: Vec<usize>,
    /// Their values, none null.
    pub values: Row,
}

/// Writes `message`, a MATCH or a NEXT.
pub(super) fn put(out: &mut Vec<u8>, message: &Message) {
    if let Message::Match(m) = message {
        out.put_u8(MATCH);
        put_table(out, &m.table);
        put_keys(out, &m.keys);
        put_ids(out, &m.columns.iter().map(|&c| u64::try_from(c).unwrap_or(u64::MAX)).collect::<Vec<_>>());
        put_row(out, &m.values);
    } else if let Message::Next(sequence, count) = message {
        out.put_u8(NEXT);
        put_table(out, sequence);
        out.put_u64(*count);
    }
}

/// The message of `kind`, MATCH or NEXT, whose body `r` reads.
pub(super) fn message(kind: u8, r: &mut Reader<'_>) -> Result<Message> {
    if kind == NEXT {
        return Ok(Message::Next(table(r)?, r.u64()?));
    }
    let (table, keys) = (table(r)?, keys(r)?);
    let count = r.u32()?;
    let columns = (0..count).map(|_| r.u64().map(|c| usize::try_from(c).unwrap_or(usize::MAX))).collect::<Result<_>>()?;
    Ok(Message::Match(Matched { table, keys, columns, values: row(r)? }))
}
