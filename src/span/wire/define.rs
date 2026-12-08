//! \[EXTENSION\] DEFINE, a definition a transaction over ranges runs on
//! every range of its spanning database, and its answer DEFINED (RULES.md
//! D3786). The branch runs the statement's text with the session's
//! default schema, its base tables taking the span tags given, and
//! answers with the ranges next to its own and its peer, so the asking
//! node reaches every range of the chain and a range joining it (RULES.md
//! D4242).

use super::{DEFINE, DEFINED, Message, put_table, table};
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
    /// Whether it runs outside a transaction, as an index's or a user's
    /// statement does, so the branch ends its own, which did nothing,
    /// first.
    pub alone: bool,
}

/// Writes `message`, a DEFINE or a DEFINED.
pub(super) fn put(out: &mut Vec<u8>, message: &Message) {
    if let Message::Define(define) = message {
        put_define(out, define);
    } else if let Message::Defined(below, above, peer) = message {
        out.put_u8(DEFINED);
        out.put_u64(*below);
        out.put_u64(*above);
        out.put_u64(*peer);
    }
}

/// The message of `kind`, DEFINE or DEFINED, whose body `r` reads.
pub(super) fn message(kind: u8, r: &mut Reader<'_>) -> Result<Message> {
    if kind == DEFINE { define(r).map(Message::Define) } else { Ok(Message::Defined(r.u64()?, r.u64()?, r.u64()?)) }
}

/// Writes `define` as DEFINE.
fn put_define(out: &mut Vec<u8>, define: &Define) {
    out.put_u8(DEFINE);
    out.put_str(&define.sql);
    out.put_str(&define.schema);
    out.put_u8(u8::from(define.alone));
    out.put_u32(u32::try_from(define.tags.len()).unwrap_or(u32::MAX));
    for (name, tag) in &define.tags {
        put_table(out, name);
        out.put_u64(*tag);
    }
}

/// The body of a DEFINE `put_define` wrote.
fn define(r: &mut Reader<'_>) -> Result<Define> {
    let (sql, schema) = (r.str()?, r.str()?);
    let alone = match r.u8()? {
        0 => false,
        1 => true,
        other => return Err(r.corrupt(&format!("no definition is marked {other}"))),
    };
    let count = r.u32()?;
    let tags = (0..count).map(|_| Ok((table(r)?, r.u64()?))).collect::<Result<_>>()?;
    Ok(Define { sql, schema, tags, alone })
}
