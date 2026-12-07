//! \[EXTENSION\] The CREATE SEQUENCE of each sequence generator, and where
//! it goes on from (RULES.md D4173). The definition is written with every
//! option, its start value as defined. After the rows, an ALTER SEQUENCE
//! RESTART WITH sets the copy's current base value to the generator's, so
//! the copy gives next the value the generator would give next. A
//! generator that has given its last value, of NO CYCLE, is restarted at
//! that value and a query draws it once, so the copy has given its last value too.
//!
//! The current base value is no transaction's [ISO/IEC 9075-2:2023
//! §4.29.1]. It is read from its counter as the statement opens, after its
//! snapshot is taken, so every value a row of the snapshot holds was given
//! before and is below it, ascending, or above it, descending. A value
//! given between the snapshot and the reading, to a transaction the
//! snapshot does not see, is not given again by the copy. That is a gap,
//! as a rolled back transaction's value is in the generator itself.

use super::super::{Cx, Item, Phase, Script, Space, qualified};
use super::{in_schema, type_needs};
use crate::catalog::SequenceDesc;
use crate::error::Result;

/// Adds the CREATE SEQUENCE of each generator of a schema scripted, and
/// the restart that makes it go on from its next value.
///
/// # Errors
///
/// SQLCODE -910 if a thread panicked holding the counters.
pub(super) fn add(cx: &Cx<'_>, script: &mut Script) -> Result<()> {
    for seq in cx.st.catalog.sequences() {
        // A GQL graph's generator is made by its CREATE GRAPH.
        if !cx.holds(&seq.name.auth) || super::super::graphs::made_by_graph(cx, &seq.name) {
            continue;
        }
        let base = cx.st.sequences.base(seq)?;
        script.push(created(cx, seq));
        for sql in restarted(seq, base) {
            let item = Item::new(Phase::After, "SEQUENCE", sql).of(&seq.name).needing(Space::Sequence, &seq.name);
            script.push(in_schema(cx, item, &seq.name));
        }
    }
    Ok(())
}

/// The CREATE SEQUENCE of `seq`, every option written.
fn created(cx: &Cx<'_>, seq: &SequenceDesc) -> Item {
    let cycle = if seq.cycle { "CYCLE" } else { "NO CYCLE" };
    let sql = format!(
        "CREATE SEQUENCE {} AS {} START WITH {} INCREMENT BY {} MAXVALUE {} MINVALUE {} {cycle}",
        qualified(&seq.name),
        seq.data_type,
        seq.start,
        seq.increment,
        seq.maximum,
        seq.minimum
    );
    let item = Item::new(Phase::Before, "SEQUENCE", sql).of(&seq.name).defining(Space::Sequence, &seq.name);
    in_schema(cx, item.needing_all(type_needs(&seq.data_type, None)), &seq.name)
}

/// The statements that make a copy of `seq`, made at its start value, go
/// on from its current base value `base`. None if `base` is its start. Past
/// the end of its cycle, of CYCLE it goes on from the start of a new
/// cycle, and of NO CYCLE it gives its last value again once, so it has no
/// value left.
fn restarted(seq: &SequenceDesc, base: i128) -> Vec<String> {
    let name = qualified(&seq.name);
    let past = if seq.ascending() { base > seq.maximum } else { base < seq.minimum };
    let (from, draw) = match (past, seq.cycle) {
        (false, _) => (base, false),
        (true, true) => (if seq.ascending() { seq.minimum } else { seq.maximum }, false),
        (true, false) => (base.saturating_sub(seq.increment), true),
    };
    if from == seq.start && !draw {
        return Vec::new();
    }
    let mut sql = vec![format!("ALTER SEQUENCE {name} RESTART WITH {from}")];
    if draw {
        sql.push(format!("SELECT NEXT VALUE FOR {name} FROM (VALUES (0)) AS X (Z)"));
    }
    sql
}
