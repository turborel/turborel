//! \[DESIGN\] (RULES.md D1507) A part of a query sent to another member of
//! a replica group, its fragment, in bytes. It is the part's pipeline,
//! the tables it reads and the cuts of its morsels, so the member reads
//! each morsel's rows as the node that cut them (RULES.md D1508). It is a
//! message of the parts protocol, version 1, the same on every platform.
//! Its fields are written through `bytes.rs`, its values as
//! `value/codec.rs` writes them and its data types as the catalog's
//! (`value/types/tags.rs`).
//!
//! ```text
//! part:   tables (count u32, each: name | generation u32 | degree u32) |
//!         plan | cuts (count u32, each: kind u8, 1 row ids (count u32,
//!         each u64) | 2 keys (count u32, each bytes)) | ranked (count
//!         u32, each: index (str), statistics), the indexes ascending
//! statistics: as `fulltext/shipped.rs` writes them
//! name:   auth (str), ident (str)
//! plan:   tag u8, then by tag (fragment/plan.rs)
//! expr:   tag u8, then by tag (fragment/expr.rs)
//! cond:   tag u8, then by tag (fragment/cond.rs)
//! ```
//!
//! A part holds only what a member evaluates alone, the same of the same
//! rows (RULES.md D1509). That is the operators a pipeline is made of
//! (`exec/parallel/pipeline.rs`), each built operand broadcast as the rows
//! the asking node read of it (`built.rs`, RULES.md D1510), and the
//! expressions and conditions over a row's columns and constants. A
//! function goes by its name in the registry and its place among those of
//! its name, a collation and a domain by name, a statement's `?` as its
//! value, and a quiet subquery as the constant it settled to. Anything
//! else, an outer reference, a subquery not settled, NEXT VALUE FOR, an
//! invoked routine, a function not deterministic or a plug-in's, a type
//! or value a plug-in made, or a large object held elsewhere, keeps the
//! part home, and `encode` gives none. A value or type of a kind built in
//! goes.
//!
//! A table is named with its generation and degree. A member whose
//! catalog holds it otherwise refuses the part, as it reads another table.
//!
//! A part calling Rank by an index, or reading its greatest through one,
//! carries the statistics its statement read of that index, its totals
//! and those of every term the calls' patterns expand to (RULES.md
//! D1578). The member weighs by them, not by its own, which are of its own
//! copy as far as it applied the log. A part whose statistics the index
//! cannot send, or more than `MOST_RANKED` indexes', stays home. A member
//! refuses bytes of more, of an index it does not hold, or of statistics
//! malformed (`Shipped::read`), and the asking node reads the part
//! (RULES.md D1519).

mod built;
mod calls;
mod cond;
mod expr;
mod named;
mod plan;

pub use built::{broadcast, built, settled};
use named::built_in_kinds;

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::bytes::{Put, Reader};
use crate::catalog::QualifiedName;
use crate::catalog::codec::{put_name, qualified};
use crate::db::State;
use crate::error::{Code, Result, SqlError};
use crate::exec::{Db, Shipments};
use crate::fulltext::shipped::Shipped;
use crate::physical::{NodeCount, Plan};
use crate::spill::{DEFAULT_WORK_MEMORY, WORK_FLOOR};
use crate::storage::Cuts;
use crate::value::Value;

/// \[DESIGN\] The deepest a plan, an expression or a condition of a part
/// nests (RULES.md R-CF-6). One deeper keeps its part home.
const MAX_DEPTH: usize = 256;

/// The tag of a branch's cuts at row ids.
const ROW_CUTS: u8 = 1;
/// The tag of a branch's cuts at an index's keys.
const KEY_CUTS: u8 = 2;

/// What a fragment's bytes are, for messages.
const WHAT: &str = "fragment of a query";

/// \[DESIGN\] (RULES.md D3931) The most indexes a part carries ranking
/// statistics of, as many as the default work area holds of the most one
/// index's take (`MOST_TERMS`, held to `WORK_FLOOR`). So what a member
/// holds to rank one part is no more than one operator may by default.
const MOST_RANKED: usize = match DEFAULT_WORK_MEMORY.checked_div(WORK_FLOOR) {
    Some(indexes) => indexes,
    None => 0,
};

/// \[DESIGN\] (RULES.md D1507) A part received, as a member runs it.
pub struct Fragment {
    /// The tables it reads, each once, as the member's catalog holds them.
    pub tables: Vec<Read>,
    /// Its pipeline.
    pub plan: Plan,
    /// The cuts of each branch of its pipeline, in order.
    pub cuts: Vec<Cuts>,
    /// The counts of its counted operators, made anew, in the order they
    /// are written, each operator before its inputs.
    pub counts: Vec<Arc<NodeCount>>,
    /// The ranking statistics its statement read, of each index it ranks
    /// by (RULES.md D1578).
    pub shipped: Shipments,
}

impl Fragment {
    /// \[DESIGN\] (RULES.md D1578) What a member runs it in, its state
    /// `st`, Rank weighing there by the statistics its statement read.
    pub fn db(&self, st: &Arc<State>) -> Db {
        Db::of(st).shipping(Arc::clone(&self.shipped))
    }
}

/// A table a part reads, its generation and its degree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Read {
    /// Its name.
    pub name: QualifiedName,
    /// Its generation (`TableDesc::generation`).
    pub generation: u32,
    /// Its columns' count.
    pub degree: u32,
}

/// \[DESIGN\] (RULES.md D1507) The bytes of the part `plan`, a pipeline,
/// of the statement executed in `db`, cut at `cuts`, a branch's each. A
/// `?` is written as its value in `db`. None if it holds anything a member
/// cannot evaluate alone (as the module's documentation says), so the
/// part runs at home.
pub fn encode(plan: &Plan, db: &Db, cuts: &[Cuts]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let tables = plan::tables(plan, db)?;
    out.put_u32(u32::try_from(tables.len()).ok()?);
    for read in &tables {
        put_name(&mut out, &read.name);
        out.put_u32(read.generation);
        out.put_u32(read.degree);
    }
    let ranked = {
        let mut writer = plan::Writer::new(db, &mut out);
        writer.plan(plan, 0)?;
        writer.ranked
    };
    out.put_u32(u32::try_from(cuts.len()).ok()?);
    for cut in cuts {
        put_cuts(&mut out, cut)?;
    }
    put_shipped(&mut out, db, ranked)?;
    Some(out)
}

/// \[DESIGN\] (RULES.md D1578, D3080) The bytes of the statistics of each
/// index `ranked` names, of the terms of its patterns there, as the
/// statement `db` runs took them for every part of it.
/// None if an index cannot send them, or they are of more than
/// `MOST_RANKED` indexes.
fn put_shipped(out: &mut Vec<u8>, db: &Db, ranked: Vec<(String, Value)>) -> Option<()> {
    let mut patterns: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for (index, pattern) in ranked {
        patterns.entry(index).or_default().push(pattern);
    }
    if patterns.len() > MOST_RANKED {
        return None;
    }
    out.put_u32(u32::try_from(patterns.len()).ok()?);
    for (index, asked) in patterns {
        // The statement's own, as its parts here weigh by (D3080).
        let statement = db.ranking_statistics(&index).ok()??;
        let shipped = Arc::clone(db.index_of(&index).ok()?).ranked()?.shipped_statistics(&asked, &*statement).ok()??;
        out.put_str(&index);
        shipped.put(out);
    }
    Some(())
}

/// The bytes of a branch's cuts.
fn put_cuts(out: &mut Vec<u8>, cuts: &Cuts) -> Option<()> {
    match cuts {
        Cuts::Rows(ids) => {
            out.put_u8(ROW_CUTS);
            out.put_u32(u32::try_from(ids.len()).ok()?);
            for &id in ids {
                out.put_u64(id);
            }
        }
        Cuts::Keys(keys) => {
            out.put_u8(KEY_CUTS);
            out.put_u32(u32::try_from(keys.len()).ok()?);
            for key in keys {
                out.put_counted(key).ok()?;
            }
        }
    }
    Some(())
}

/// \[DESIGN\] (RULES.md D1507) The part `bytes` hold, as `db`, a member's
/// state, holds what it names.
///
/// # Errors
///
/// SQLCODE -919 (SQLSTATE 08006) if the bytes are malformed, and SQLCODE
/// -910 if a table is not as the part read it, of another generation or
/// degree, or if the part names a table, index, function, collation or
/// domain `db` does not hold.
pub fn decode(bytes: &[u8], db: &State) -> Result<Fragment> {
    decoded(bytes, db, checked)
}

/// \[EXTENSION\] (RULES.md D3774) The part `bytes` hold, sent by another
/// range of a spanning database to read its table of span tag `tag`.
/// Generations differ between ranges, so each table it reads must be of
/// that tag and of the degree it was read at.
///
/// # Errors
///
/// As `decode`, a table of another tag refused as one of another
/// generation is.
pub fn decode_spanned(bytes: &[u8], db: &State, tag: u64) -> Result<Fragment> {
    decoded(bytes, db, |read, db| {
        let table = db.catalog.table(&read.name).ok_or_else(|| missing(&format!("table {}", read.name)))?;
        if table.span != tag || u32::try_from(table.columns.len()).ok() != Some(read.degree) {
            let message = format!(
                "[EXTENSION] RULES.md D3774: a piece reads the table {} of span tag {tag} and degree {}, here of tag {} and {} columns",
                read.name,
                read.degree,
                table.span,
                table.columns.len()
            );
            return Err(SqlError::new(Code::Api, message));
        }
        Ok(())
    })
}

/// `decode`'s work, each table it reads checked by `check`.
fn decoded(bytes: &[u8], db: &State, check: impl Fn(&Read, &State) -> Result<()>) -> Result<Fragment> {
    let mut r = Reader::received(bytes, WHAT).with_types(built_in_kinds());
    let mut tables = Vec::new();
    for _ in 0..r.u32()? {
        let read = Read { name: qualified(&mut r)?, generation: r.u32()?, degree: r.u32()? };
        check(&read, db)?;
        tables.push(read);
    }
    let mut reading = plan::Reading::new(db, &tables);
    let plan = reading.plan(&mut r, 0)?;
    let counts = reading.counts();
    let mut cuts = Vec::new();
    for _ in 0..r.u32()? {
        cuts.push(read_cuts(&mut r)?);
    }
    let shipped = read_shipped(&mut r, db)?;
    r.finish()?;
    Ok(Fragment { tables, plan, cuts, counts, shipped })
}

/// The ranking statistics of each index, as `put_shipped` wrote them.
///
/// # Errors
///
/// As `decode`, of more than `MOST_RANKED` indexes, indexes not ascending,
/// or statistics malformed (`Shipped::read`); SQLCODE -910 if `db` holds
/// no index of a name.
fn read_shipped(r: &mut Reader<'_>, db: &State) -> Result<Shipments> {
    let count = usize::try_from(r.u32()?).unwrap_or(usize::MAX);
    if count > MOST_RANKED {
        return Err(r.corrupt(&format!("a part ranks by {count} indexes, more than {MOST_RANKED}")));
    }
    let mut shipped = BTreeMap::new();
    for _ in 0..count {
        let index = r.str()?;
        if shipped.last_key_value().is_some_and(|(last, _)| *last >= index) {
            return Err(r.corrupt("a part's ranked indexes are not ascending"));
        }
        if db.catalog.index(&index).is_none() {
            return Err(missing(&format!("index {index}")));
        }
        let statistics = Arc::new(Shipped::read(r)?);
        shipped.insert(index, statistics);
    }
    Ok(Arc::new(shipped))
}

/// A branch's cuts, as `put_cuts` wrote them.
fn read_cuts(r: &mut Reader<'_>) -> Result<Cuts> {
    match r.u8()? {
        ROW_CUTS => {
            let mut ids = Vec::new();
            for _ in 0..r.u32()? {
                ids.push(r.u64()?);
            }
            Ok(Cuts::Rows(ids))
        }
        KEY_CUTS => {
            let mut keys = Vec::new();
            for _ in 0..r.u32()? {
                keys.push(r.bytes()?.to_vec());
            }
            Ok(Cuts::Keys(keys))
        }
        tag => Err(r.corrupt(&format!("no kind of cuts has tag {tag}"))),
    }
}

/// Whether `db` holds the table `read` as the part read it.
///
/// # Errors
///
/// SQLCODE -910 if it holds no such table, or one of another generation
/// or degree.
fn checked(read: &Read, db: &State) -> Result<()> {
    let Some(table) = db.catalog.table(&read.name) else { return Err(missing(&format!("table {}", read.name))) };
    let degree = u32::try_from(table.columns.len()).ok();
    if table.generation != read.generation || degree != Some(read.degree) {
        let message = format!(
            "[DESIGN] (RULES.md D1507) a part reads the table {} of generation {} and degree {}, here of generation {} and {} columns",
            read.name,
            read.generation,
            read.degree,
            table.generation,
            table.columns.len()
        );
        return Err(SqlError::new(Code::Api, message));
    }
    Ok(())
}

/// \[DESIGN\] (RULES.md D1507) The error of a part that names `what`,
/// which the member does not hold.
fn missing(what: &str) -> SqlError {
    SqlError::new(Code::Api, format!("[DESIGN] (RULES.md D1507) a part names the {what}, which this member does not hold"))
}

// Unit tests of every node, expression, condition and value kind a part
// holds written and read back, of what keeps a part home, of malformed
// bytes and of tables changed (RULES.md R-TEST-1, R-TEST-2).
#[cfg(test)]
mod tests;
