//! How a zone is tested for a scan's conditions, each conjunct prepared
//! once for every zone (`Zones::ranges`, `Zones::share`).

use super::Zone;
use crate::storage::{Conjunct, Conjunction};
use crate::value::Value;

/// How a zone is tested for one conjunct, prepared once for every zone.
pub(super) enum Test<'c> {
    /// It reads a column not kept, so every zone may match.
    Any,
    /// Of one column, kept at this place.
    One(&'c Conjunct, usize),
    /// Of several, each kept, with each column and its place, and the
    /// bounds' width the conjunct reads, one past its last column.
    Many(&'c Conjunct, Vec<(usize, usize)>, usize),
}

/// The tests of `conditions`, of the columns `kept`.
pub(super) fn prepared<'c>(conditions: &'c Conjunction, kept: &[usize]) -> Vec<Test<'c>> {
    let place = |column: &usize| kept.iter().position(|k| k == column);
    conditions
        .conjuncts()
        .iter()
        .map(|c| {
            let columns = c.columns();
            let places: Option<Vec<(usize, usize)>> = columns.iter().map(|col| place(col).map(|at| (*col, at))).collect();
            match places.as_deref() {
                None => Test::Any,
                Some(&[(_, at)]) => Test::One(c, at),
                Some(_) => {
                    let places = places.unwrap_or_default();
                    let width = places.iter().map(|&(column, _)| column).max().map_or(0, |last| last.saturating_add(1));
                    Test::Many(c, places, width)
                }
            }
        })
        .collect()
}

/// Whether a row of `zone` may pass each of `tests`. Every row of a zone
/// not known may. A test of several columns lays their bounds out in
/// `bounds`, which the caller keeps from zone to zone so it is allocated
/// once a scan.
pub(super) fn passes(zone: &Zone, tests: &[Test<'_>], bounds: &mut Vec<Option<(Value, Value)>>) -> bool {
    if !zone.known {
        return true;
    }
    tests.iter().all(|test| match test {
        Test::Any => true,
        Test::One(Conjunct::Null { not: false, .. }, at) => zone.nulls.get(*at).copied().unwrap_or(true),
        Test::One(c, at) => c.may_match_range(zone.bounds.get(*at).and_then(Option::as_ref)),
        Test::Many(c, places, width) => {
            bounds.clear();
            bounds.resize(*width, None);
            for &(column, at) in places {
                if let (Some(slot), Some(b)) = (bounds.get_mut(column), zone.bounds.get(at)) {
                    slot.clone_from(b);
                }
            }
            c.may_match(bounds)
        }
    })
}
