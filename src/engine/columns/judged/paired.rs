//! \[DESIGN\] (RULES.md D1461) A comparison of two columns of the table a
//! scan is told (`Conjunct::Paired`), judged by the scan of the rows the
//! conjuncts of one column kept, each column's vector decoded once for
//! the run, before it decodes the columns the filter does not read. Of
//! two vectors of integers of one scale, or of datetimes of the same
//! fields and of no time zone, their units are compared; of any others
//! their values, as the filter compares them. A row where either is null,
//! or whose values do not compare, is not kept, as the comparison is
//! unknown [X3.135-1986 §5.11 GR1], so what the scan keeps is what the
//! filter keeps, and the comparison is judged exactly (RULES.md D1266).

use std::cmp::Ordering;

use super::{judged_type, rows};
use crate::engine::columns::group::{Group, Seal};
use crate::engine::columns::scan::{Reading, column_of_run};
use crate::error::Result;
use crate::storage::mask::index;
use crate::storage::{Column, Conjunct, Mask, Vetted};
use crate::value::{CompOp, DataType, compare};

/// \[DESIGN\] A comparison of two columns the scan judges.
#[derive(Debug, Clone)]
pub(super) struct Pair {
    /// Its conjunct's place in the condition.
    at: usize,
    left: usize,
    op: CompOp,
    right: usize,
}

impl Pair {
    /// `conjunct`, at `at` in the condition, as a pair the scan judges, if
    /// it compares two columns of `types` whose vectors it judges, neither
    /// of character strings, whose texts the filter compares padded.
    pub(super) fn of((at, conjunct): (usize, &Conjunct), types: &[DataType]) -> Option<Pair> {
        let Conjunct::Paired { left, op, right } = conjunct else { return None };
        let text = |t: &DataType| matches!(t, DataType::Character { .. } | DataType::Varying { .. } | DataType::Distinct(_));
        let judged = |c: &usize| types.get(*c).is_some_and(|t| judged_type(t) && !text(t));
        (judged(left) && judged(right)).then(|| Pair { at, left: *left, op: *op, right: *right })
    }

    /// Its bit among the conjuncts judged exactly (`Vetted::bit`).
    pub(super) fn bit(&self) -> u64 {
        Vetted::bit(self.at)
    }

    /// The rows of `given`, or of all, of the run `from` to `to` of `group`
    /// it keeps, each column decoded once for the run and held in `decoded`.
    ///
    /// # Errors
    ///
    /// As decoding a chunk.
    pub(super) fn judge<S: Seal>(
        &self,
        group: &Group,
        (pages, prepared): Reading<'_, '_, S>,
        (types, (from, to)): (&[DataType], (u32, u32)),
        (given, decoded): (Option<&[u32]>, &mut Vec<(usize, Column)>),
    ) -> Result<Vec<u32>> {
        for column in [self.left, self.right] {
            let Some(t) = types.get(column) else { continue };
            if !decoded.iter().any(|(c, _)| *c == column) {
                decoded.push((column, column_of_run(group, (pages, &mut *prepared), (column, t), (from, to))?));
            }
        }
        let find = |c: usize| decoded.iter().find(|(at, _)| *at == c).map(|(_, column)| column);
        let (Some(a), Some(b)) = (find(self.left), find(self.right)) else { return Ok(given.map_or_else(Vec::new, <[u32]>::to_vec)) };
        Ok(self.kept((a, b), given))
    }

    /// The rows of `given`, or of all, the comparison keeps of `a` and `b`.
    fn kept(&self, (a, b): (&Column, &Column), given: Option<&[u32]>) -> Vec<u32> {
        if let (Column::Datetimes(x), Column::Datetimes(y)) = (a, b)
            && x.moment == y.moment
            && !x.zoned
            && !y.zoned
        {
            return by_units(self.op, (&x.utc, &y.utc), (x.nulls.as_ref(), y.nulls.as_ref()), given);
        }
        if let (Column::Ints(x), Column::Ints(y)) = (a, b)
            && x.scale == y.scale
        {
            return by_units(self.op, (&x.units, &y.units), (x.nulls.as_ref(), y.nulls.as_ref()), given);
        }
        // As the filter compares them: a pair that does not compare is unknown.
        let (x, y) = (a.values(), b.values());
        let keeps = |r: u32| x.get(index(r)).zip(y.get(index(r))).is_some_and(|(p, q)| compare(p, q).is_some_and(|o| self.op.holds(o)));
        rows(x.len(), given).iter().copied().filter(|&r| keeps(r)).collect()
    }
}

/// The rows of `given`, or of all, whose units of `x` and `y`, neither
/// null by `nulls`, hold to `op`.
fn by_units(op: CompOp, (x, y): (&[i64], &[i64]), nulls: (Option<&Mask>, Option<&Mask>), given: Option<&[u32]>) -> Vec<u32> {
    let null = |m: Option<&Mask>, r: usize| m.is_some_and(|m| m.get(r));
    let order = |r: usize| x.get(r).zip(y.get(r)).map(|(p, q)| p.cmp(q)).unwrap_or(Ordering::Equal);
    let keeps = |r: usize| !null(nulls.0, r) && !null(nulls.1, r) && x.get(r).is_some() && op.holds(order(r));
    rows(x.len(), given).iter().copied().filter(|&r| keeps(index(r))).collect()
}
