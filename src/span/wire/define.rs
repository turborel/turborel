//! \[EXTENSION\] DEFINE, a definition a transaction over ranges runs on
//! every range of its spanning database, and its answer DEFINED (RULES.md
//! D3786). The branch runs the statement's text with the session's
//! default schema, its base tables taking the span tags given, and
//! answers with the ranges next to its own, so the asking node reaches
//! every range of the chain.

use super::{DEFINE, put_table, table};
use crate::bytes::{Put, Reader};
use crate::catalog::QualifiedName;
use crate::error::Result;

/// \[EXTENSION\] A definition run on a branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Define {
    /// The statement's text.
    pub sql: String,
    /// The default schema it ran with.
    pub schema: String,
    /// The span tags the base tables it makes take, by name.
    pub tags: Vec<(QualifiedName, u64)>,
}

/// Writes `define` as DEFINE.
pub(super) fn put_define(out: &mut Vec<u8>, define: &Define) {
    out.put_u8(DEFINE);
    out.put_str(&define.sql);
    out.put_str(&define.schema);
    out.put_u32(u32::try_from(define.tags.len()).unwrap_or(u32::MAX));
    for (name, tag) in &define.tags {
        put_table(out, name);
        out.put_u64(*tag);
    }
}

/// The body of a DEFINE `put_define` wrote.
pub(super) fn define(r: &mut Reader<'_>) -> Result<Define> {
    let (sql, schema) = (r.str()?, r.str()?);
    let count = r.u32()?;
    let tags = (0..count).map(|_| Ok((table(r)?, r.u64()?))).collect::<Result<_>>()?;
    Ok(Define { sql, schema, tags })
}
