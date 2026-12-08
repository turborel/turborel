//! \[EXTENSION\] (RULES.md D3774) Whether a read of a table reaches rows
//! of other ranges. A table that spans no ranges, or whose keys its own
//! range holds all of, is read where it lies as any table is, by every
//! path the executor has. A read of a spanning table reaches other ranges
//! only if the keys it reads are not all its own range's. A probe of the
//! primary key reads the keys its values begin with, or lie between, so a
//! read of a key its own range holds stays on its fast paths too.

use crate::catalog::{IndexDesc, QualifiedName, TableDesc};
use crate::db::State;
use crate::index::Probe;
use crate::span::keys::{Interval, table, table_start};
use crate::value::{CompOp, Value};

/// \[EXTENSION\] Whether a whole read of `name` may reach rows of other
/// ranges: it spans ranges, its database was told its range's bounds, and
/// they do not hold all of its keys.
pub(crate) fn table_reaches(st: &State, name: &QualifiedName) -> bool {
    if !st.jobs.ranging().spans() {
        return false;
    }
    st.catalog.table(name).is_some_and(|desc| desc.span != 0 && keys_reach(st, &table(desc.span)))
}

/// \[EXTENSION\] Whether a read of the keys `keys` may reach rows of other
/// ranges, its own range not holding them all.
pub(crate) fn keys_reach(st: &State, keys: &Interval) -> bool {
    st.jobs.ranging().bounds().is_some_and(|own| !own.keys.contains(keys))
}

/// \[EXTENSION\] Whether a read of `name` through `index` under `probe`,
/// its values placed, may reach rows of other ranges.
pub(crate) fn probe_reaches(st: &State, (name, index): (&QualifiedName, &str), probe: &Probe) -> bool {
    if !st.jobs.ranging().spans() {
        return false;
    }
    let Some(desc) = st.catalog.table(name).filter(|d| d.span != 0) else { return false };
    let keys = probed_keys(st, (desc, index), probe).unwrap_or_else(|| table(desc.span));
    keys_reach(st, &keys)
}

/// \[EXTENSION\] Whether `ix` orders the rows of `desc` as its span keys
/// do: by its primary key's columns, of no collation or expression.
pub(crate) fn keys_primary(desc: &TableDesc, ix: &IndexDesc) -> bool {
    Some(ix.columns.as_slice()) == desc.primary_key() && ix.expressions.is_empty() && ix.collations.iter().all(Option::is_none)
}

/// A bound a probe sets on a key column: its comparison and value.
type Bound<'a> = Option<(CompOp, &'a Value)>;

/// \[EXTENSION\] The keys a read of `desc` through `index` under `probe`
/// reads, if `index` is its primary key's, of no collation or expression,
/// and `probe` bounds its first columns: those its equal values begin
/// with, within the bounds of the column after them if it has some. None
/// for any other read, which reads every key of the table.
pub(crate) fn probed_keys(st: &State, (desc, index): (&TableDesc, &str), probe: &Probe) -> Option<Interval> {
    let primary = desc.primary_key()?;
    let ix = st.catalog.index(index).filter(|ix| ix.table == desc.name)?;
    if !keys_primary(desc, ix) {
        return None;
    }
    let (equal, low, high): (&[Value], Bound<'_>, Bound<'_>) = match probe {
        Probe::Compare { op, value } => (&[], Some((*op, value)), Some((*op, value))),
        Probe::Prefix { equal, then } => (equal, then.as_ref().map(|(op, v)| (*op, v)), then.as_ref().map(|(op, v)| (*op, v))),
        Probe::Range { equal, low, high } => (equal, Some((low.0, &low.1)), Some((high.0, &high.1))),
        Probe::All | Probe::Columns(_) | Probe::Predicate { .. } | Probe::Xml(_) => return None,
    };
    let types: Vec<_> = primary.iter().filter_map(|c| desc.columns.get(*c)).map(|c| c.data_type.clone()).collect();
    let key = |values: &[&Value]| -> Option<Vec<u8>> {
        let owned: Vec<Value> = equal.iter().chain(values.iter().copied()).cloned().collect();
        let mut out = table_start(desc.span);
        crate::engine::key::encode_key(&owned, types.get(..owned.len())?, &mut out).ok()?;
        Some(out)
    };
    let whole = table(desc.span);
    let prefix = key(&[])?;
    let mut keys = Interval { high: successor(&prefix).or(whole.high.clone()), low: prefix };
    if let Some((CompOp::Eq | CompOp::Gt | CompOp::Ge, v)) = low {
        keys.low = key(&[v])?;
    }
    match high {
        Some((CompOp::Lt, v)) => keys.high = Some(key(&[v])?),
        Some((CompOp::Le | CompOp::Eq, v)) => keys.high = key(&[v]).as_deref().and_then(successor).or(keys.high),
        Some(_) | None => {}
    }
    Some(whole.meet(&keys))
}

/// The least key past every key beginning with `prefix`, none if none is.
fn successor(prefix: &[u8]) -> Option<Vec<u8>> {
    let mut next = prefix.to_vec();
    while let Some(last) = next.pop() {
        if last < u8::MAX {
            next.push(last.saturating_add(1));
            return Some(next);
        }
    }
    None
}
