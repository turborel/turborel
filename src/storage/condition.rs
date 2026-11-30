//! \[DESIGN\] The conditions rows were chosen by. They come from an index
//! (`TableStorage::read_by_condition`), or from a filter a scan is told
//! (`TableStorage::scan_where`).

use std::cmp::Ordering;
use std::sync::Arc;

use super::Row;
use crate::index::Probe;
use crate::value::{CompOp, Value, compare};

mod liked;
mod members;
mod threshold;
pub use liked::Liked;
pub use members::{Held, Members};
pub use threshold::Threshold;

/// \[DESIGN\] A condition rows were chosen by through an index. Their values
/// in `columns`, the index's, answer `probe` (`TableStorage::read_by_condition`).
#[derive(Debug, Clone)]
pub struct Condition {
    /// The index's columns.
    pub columns: Vec<usize>,
    /// What the index was asked.
    pub probe: Probe,
}

impl Condition {
    /// Whether `row` may be one the index chooses. Every column of the key
    /// is not null (`Index::insert`), and the key answers the probe
    /// (`Probe::answers`). So this is never narrower than what the index
    /// returns. For a function or an XML lookup, every key is a candidate,
    /// including nulls. Storage never calls the function, because it may
    /// hold a lock here (RULES.md D34, R-ERR-4).
    pub fn matches(&self, row: &Row) -> bool {
        let key: Option<Vec<&Value>> = self.columns.iter().map(|&c| row.get(c)).collect();
        key.is_some_and(|k| self.matches_key(&k))
    }

    /// As `matches`, of a row whose values of the condition's columns, in
    /// their order, are `key`.
    pub fn matches_key(&self, key: &[&Value]) -> bool {
        if self.probe.opaque() {
            return true;
        }
        !key.iter().any(|v| v.is_null()) && self.probe.answers(key.iter().copied())
    }

    /// Whether a row whose every column's value is within `bounds`, its
    /// least and greatest not null, may match. It is never narrower than
    /// whether one does, because each column is taken alone. A column with
    /// no bounds has no value not null, so no comparison matches. For a
    /// function or an XML lookup (`Probe::opaque`) it returns true, because
    /// these bounds cannot tell which rows the function selects.
    pub fn may_match(&self, bounds: &[Option<(Value, Value)>]) -> bool {
        if self.probe.opaque() {
            return true;
        }
        let ranges: Option<Vec<&(Value, Value)>> = self.columns.iter().map(|&c| bounds.get(c).and_then(Option::as_ref)).collect();
        let Some(ranges) = ranges else { return false };
        match &self.probe {
            Probe::All | Probe::Predicate { .. } | Probe::Xml(_) => true,
            Probe::Columns(each) => each.iter().all(|c| ranges.get(c.column).is_some_and(|r| within(c.op, r, &c.value))),
            Probe::Compare { op, value } => ranges.first().is_some_and(|r| within(*op, r, value)),
            Probe::Prefix { equal, then } => {
                equal.iter().zip(&ranges).all(|(v, r)| within(CompOp::Eq, r, v))
                    && then.as_ref().is_none_or(|(op, v)| ranges.get(equal.len()).is_some_and(|r| within(*op, r, v)))
            }
            Probe::Range { equal, low, high } => {
                let next = ranges.get(equal.len());
                equal.iter().zip(&ranges).all(|(v, r)| within(CompOp::Eq, r, v))
                    && next.is_some_and(|r| within(low.0, r, &low.1) && within(high.0, r, &high.1))
            }
        }
    }
}

/// \[DESIGN\] A condition true of every row a filter keeps, that a scan
/// is told (`TableStorage::scan_where`).
#[derive(Debug, Clone)]
pub enum Conjunct {
    /// Of an index's kind. The values of its columns answer its probe.
    Condition(Condition),
    /// [X3.135-1986 §5.15] `column IS NULL`, or IS NOT NULL if `not`.
    Null {
        /// The column.
        column: usize,
        /// IS NOT NULL was written.
        not: bool,
    },
    /// [X3.135-1986 §5.13] `column IN (values)`, each a constant.
    In {
        /// The column.
        column: usize,
        /// The constants.
        values: Vec<Value>,
    },
    /// [X3.135-1986 §5.13] `column NOT IN (values)`, each a constant not
    /// null.
    NotIn {
        /// The column.
        column: usize,
        /// The constants.
        values: Vec<Value>,
    },
    /// [X3.135-1986 §5.18] An OR of conjuncts of one column, true if any of them is.
    Any(Vec<Conjunct>),
    /// \[DESIGN\] (RULES.md D379) The bound of a sort's first key, `column`,
    /// as it holds rows. A row past it is not among the first. It is true
    /// of every row the sort would keep, and the sort judges each row it
    /// is given, so a scan may pass over a group or a part past it, and may
    /// leave out a row past it or of a null key (RULES.md D1241), or give
    /// either.
    Dynamic {
        /// The column.
        column: usize,
        /// The bound, raised as the sort holds rows.
        threshold: Arc<Threshold>,
    },
    /// \[DESIGN\] (RULES.md D600) The spans of a column's values a hash
    /// join's runtime filter holds its keys in, with a span of one value for
    /// each of a few keys. It is true of every row, because the join's filter
    /// judges them. A scan passes over groups and parts none of whose values
    /// lies in a span.
    Spans {
        /// The column.
        column: usize,
        /// The spans, least and greatest, ascending and apart.
        spans: Arc<[(Value, Value)]>,
    },
    /// \[DESIGN\] (RULES.md D1294) The keys a hash join's runtime filter
    /// holds, of `column`. True of every row the join keeps, as no built
    /// row matches a row whose key it does not hold, and the join's own
    /// filter and probe judge each row given. So a scan may leave out a
    /// row whose key it does not hold, or give it.
    Among {
        /// The column.
        column: usize,
        /// The keys.
        members: Arc<Members>,
    },
    /// [ISO/IEC 9075-2:2023 §4.3.2, §8.2 GR3b] (RULES.md D1183) `column
    /// <op> constant` of a character string under a collation of NO PAD
    /// that orders strings as their octets do. The octets are compared, a
    /// prefix is the less, and neither is padded with spaces.
    Unpadded {
        /// The column.
        column: usize,
        /// The comparison operator.
        op: CompOp,
        /// The constant's octets.
        octets: Vec<u8>,
    },
    /// [X3.135-1986 §5.11] (RULES.md D1461) `left <op> right`, a
    /// comparison of two columns of the table, as the filter compares
    /// them. It is true of no row where either is null, and true of a row
    /// whose values do not compare, which the filter judges.
    Paired {
        /// The column before the operator.
        left: usize,
        /// The comparison operator.
        op: CompOp,
        /// The column after it.
        right: usize,
    },
    /// [X3.135-1986 §5.14] (RULES.md D1251) `column LIKE pattern` or
    /// `column NOT LIKE pattern`, of a constant pattern of no `_`. A
    /// column store's scan judges it of a VARCHAR column's texts in place,
    /// and of those coded by a table of symbols by the pattern's machine.
    /// Where it does not, it gives every row, which the filter judges as it
    /// judges every row given.
    Like {
        /// The column.
        column: usize,
        /// The pattern, whether NOT was written, and its machine.
        like: Arc<Liked>,
    },
}

impl Conjunct {
    /// The columns it reads, in the order `matches_key` takes their values.
    pub fn columns(&self) -> Vec<usize> {
        match self {
            Conjunct::Condition(c) => c.columns.clone(),
            Conjunct::Null { column, .. }
            | Conjunct::In { column, .. }
            | Conjunct::NotIn { column, .. }
            | Conjunct::Dynamic { column, .. }
            | Conjunct::Spans { column, .. }
            | Conjunct::Among { column, .. }
            | Conjunct::Unpadded { column, .. }
            | Conjunct::Like { column, .. } => vec![*column],
            Conjunct::Paired { left, right, .. } => vec![*left, *right],
            Conjunct::Any(each) => {
                let mut columns: Vec<usize> = each.iter().flat_map(Conjunct::columns).collect();
                columns.sort_unstable();
                columns.dedup();
                columns
            }
        }
    }

    /// Whether `row` may be one it is true of.
    pub fn matches(&self, row: &Row) -> bool {
        let key: Option<Vec<&Value>> = self.columns().iter().map(|&c| row.get(c)).collect();
        key.is_some_and(|k| self.matches_key(&k))
    }

    /// As `matches`, of a row whose values of its columns, in their order,
    /// are `key`.
    pub fn matches_key(&self, key: &[&Value]) -> bool {
        match self {
            Conjunct::Condition(c) => c.matches_key(key),
            Conjunct::Null { not, .. } => key.first().is_some_and(|v| v.is_null() != *not),
            Conjunct::In { values, .. } => key.first().is_some_and(|v| values.iter().any(|c| compare(v, c) == Some(Ordering::Equal))),
            Conjunct::NotIn { values, .. } => {
                key.first().is_some_and(|v| values.iter().all(|c| compare(v, c).is_some_and(Ordering::is_ne)))
            }
            // Each conjunct reads the same one column, so each takes the same key.
            Conjunct::Any(each) => each.iter().any(|c| c.matches_key(key)),
            Conjunct::Dynamic { .. } | Conjunct::Spans { .. } | Conjunct::Among { .. } => true,
            Conjunct::Paired { op, .. } => paired_keeps(*op, key),
            Conjunct::Unpadded { op, octets, .. } => key
                .first()
                .and_then(|v| if let Value::Char(s) = v { Some(s.as_bytes().cmp(octets)) } else { None })
                .is_some_and(|o| op.holds(o)),
            // Unknown of a null [X3.135-1986 §5.14 GR4]. A value not a
            // string held, as a large object's, is the filter's to read.
            Conjunct::Like { like, .. } => {
                key.first().is_some_and(|v| if let Value::Char(s) = v { like.keeps(s.as_bytes()) } else { !v.is_null() })
            }
        }
    }

    /// Whether a row whose every column's value is within `bounds`, its
    /// least and greatest not null, may be one it is true of. It is never
    /// narrower than whether one is. The bounds say nothing of nulls, so IS
    /// NULL may be true of any row.
    pub fn may_match(&self, bounds: &[Option<(Value, Value)>]) -> bool {
        match self {
            Conjunct::Condition(c) => c.may_match(bounds),
            // A LIKE's prefix's bounds are told beside it (`logical/pushed.rs`),
            // and a filter's range and spans beside its keys (RULES.md D1294).
            Conjunct::Null { not: false, .. } | Conjunct::Like { .. } | Conjunct::Among { .. } => true,
            Conjunct::Null { column, not: true } => bounds.get(*column).is_some_and(Option::is_some),
            Conjunct::In { column, values } => {
                bounds.get(*column).and_then(Option::as_ref).is_some_and(|r| values.iter().any(|v| within(CompOp::Eq, r, v)))
            }
            Conjunct::NotIn { column, values } => bounds.get(*column).and_then(Option::as_ref).is_some_and(|r| !one_of(r, values)),
            Conjunct::Any(each) => each.iter().any(|c| c.may_match(bounds)),
            Conjunct::Dynamic { column, threshold } => threshold.may_match(bounds.get(*column).and_then(Option::as_ref)),
            Conjunct::Spans { column, spans } => meets(spans, bounds.get(*column).and_then(Option::as_ref)),
            Conjunct::Unpadded { column, op, octets } => unpadded_within(*op, bounds.get(*column).and_then(Option::as_ref), octets),
            Conjunct::Paired { left, op, right } => {
                let range = |c: &usize| bounds.get(*c).and_then(Option::as_ref);
                range(left).zip(range(right)).is_some_and(|(l, r)| paired_within(*op, l, r))
            }
        }
    }
}

impl Conjunct {
    /// As `may_match`, of a conjunct of one column, whose values not null
    /// are within `range`, if any. A comparison or a list allocates nothing.
    pub fn may_match_range(&self, range: Option<&(Value, Value)>) -> bool {
        match self {
            Conjunct::Condition(Condition { probe: Probe::Compare { op, value }, .. }) => range.is_some_and(|r| within(*op, r, value)),
            Conjunct::In { values, .. } => range.is_some_and(|r| values.iter().any(|v| within(CompOp::Eq, r, v))),
            Conjunct::Null { not, .. } => !*not || range.is_some(),
            Conjunct::NotIn { values, .. } => range.is_some_and(|r| !one_of(r, values)),
            Conjunct::Any(each) => each.iter().any(|c| c.may_match_range(range)),
            Conjunct::Dynamic { threshold, .. } => threshold.may_match(range),
            Conjunct::Spans { spans, .. } => meets(spans, range),
            Conjunct::Unpadded { op, octets, .. } => unpadded_within(*op, range, octets),
            // A comparison of two columns is told one column's range alone.
            Conjunct::Like { .. } | Conjunct::Among { .. } | Conjunct::Paired { .. } => true,
            Conjunct::Condition(c) => {
                let Some(&column) = c.columns.first() else { return true };
                let mut bounds = vec![None; column.saturating_add(1)];
                if let Some(slot) = bounds.get_mut(column) {
                    *slot = range.cloned();
                }
                c.may_match(&bounds)
            }
        }
    }
}

/// \[DESIGN\] Conditions rows were chosen by, each true of every row
/// chosen. They are those of a filter a scan is told
/// (`TableStorage::scan_where`), or an index's one
/// (`TableStorage::read_by_condition`).
#[derive(Debug, Clone)]
pub struct Conjunction(pub Vec<Conjunct>);

impl Conjunction {
    /// The rows `condition` chose.
    pub fn of(condition: Condition) -> Conjunction {
        Conjunction(vec![Conjunct::Condition(condition)])
    }

    /// Its conjuncts.
    pub fn conjuncts(&self) -> &[Conjunct] {
        &self.0
    }

    /// The columns its conjuncts read, each once.
    pub fn columns(&self) -> Vec<usize> {
        let mut columns: Vec<usize> = self.0.iter().flat_map(Conjunct::columns).collect();
        columns.sort_unstable();
        columns.dedup();
        columns
    }

    /// Whether `row` may be one chosen, which is whether each conjunct matches it.
    pub fn matches(&self, row: &Row) -> bool {
        self.0.iter().all(|c| c.matches(row))
    }

    /// Whether a row whose every column's value is within `bounds` may be
    /// one chosen, which is whether each conjunct may match it.
    pub fn may_match(&self, bounds: &[Option<(Value, Value)>]) -> bool {
        self.0.iter().all(|c| c.may_match(bounds))
    }
}

/// Whether every value from `least` to `greatest` is one of `values`. That
/// holds only if they are one value, and that value is one of them.
fn one_of((least, greatest): &(Value, Value), values: &[Value]) -> bool {
    compare(least, greatest) == Some(Ordering::Equal) && values.iter().any(|v| compare(least, v) == Some(Ordering::Equal))
}

/// Whether a character string within `range`, its least and greatest as
/// strings compare padded, may hold to `octets` by `op` compared unpadded.
/// Equal octets are equal padded too, so an equality passes over a range
/// the constant is outside. A string below or above the constant unpadded
/// may be equal, above or below it padded. So `'a'` is to `'a '`, and to
/// `'a'` and a tab. So no other comparison passes over a range. A range of
/// no value holds none.
fn unpadded_within(op: CompOp, range: Option<&(Value, Value)>, octets: &[u8]) -> bool {
    let Some(range) = range else { return false };
    match op {
        CompOp::Eq => std::str::from_utf8(octets).is_ok_and(|text| within(CompOp::Eq, range, &Value::Char(text.into()))),
        CompOp::Ne | CompOp::Lt | CompOp::Le | CompOp::Gt | CompOp::Ge => true,
    }
}

/// Whether a value within `range`, if any, may lie in one of `spans`,
/// ascending and apart. It may if the first span not wholly below the range,
/// found by halving, starts within it. It may of values that do not compare.
fn meets(spans: &[(Value, Value)], range: Option<&(Value, Value)>) -> bool {
    let Some((least, greatest)) = range else { return false };
    let first = spans.partition_point(|(_, end)| compare(end, least) == Some(Ordering::Less));
    spans.get(first).is_some_and(|(start, _)| compare(start, greatest) != Some(Ordering::Greater))
}

/// Whether `key`, the values of a comparison of two columns, holds to `op`
/// (`Conjunct::Paired`). It never does of a null, as the comparison is
/// unknown [X3.135-1986 §5.11 GR1], and of values that do not compare it may.
fn paired_keeps(op: CompOp, key: &[&Value]) -> bool {
    let [a, b] = key else { return true };
    !a.is_null() && !b.is_null() && compare(a, b).is_none_or(|o| op.holds(o))
}

/// Whether a value within `left` may compare by `op` with one within
/// `right`, as some value of `left` may hold to the end of `right` the
/// comparison is likeliest to hold of.
fn paired_within(op: CompOp, left: &(Value, Value), right: &(Value, Value)) -> bool {
    let (least, greatest) = right;
    match op {
        CompOp::Eq => within(CompOp::Le, left, greatest) && within(CompOp::Ge, left, least),
        CompOp::Ne => within(CompOp::Ne, left, least) || within(CompOp::Ne, left, greatest),
        CompOp::Lt | CompOp::Le => within(op, left, greatest),
        CompOp::Gt | CompOp::Ge => within(op, left, least),
    }
}

/// Whether a value from `least` to `greatest` may compare with `v` by `op`.
/// Values that do not compare may.
fn within(op: CompOp, (least, greatest): &(Value, Value), v: &Value) -> bool {
    let not = |a: &Value, b: &Value, o: Ordering| compare(a, b) != Some(o);
    match op {
        CompOp::Eq => not(least, v, Ordering::Greater) && not(v, greatest, Ordering::Greater),
        CompOp::Ne => !(compare(least, v) == Some(Ordering::Equal) && compare(greatest, v) == Some(Ordering::Equal)),
        CompOp::Lt => not(least, v, Ordering::Greater) && not(least, v, Ordering::Equal),
        CompOp::Le => not(least, v, Ordering::Greater),
        CompOp::Gt => not(greatest, v, Ordering::Less) && not(greatest, v, Ordering::Equal),
        CompOp::Ge => not(greatest, v, Ordering::Less),
    }
}

// Unit tests of whether rows within bounds may match a conjunct
// (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::Decimal;

    fn n(v: i128) -> Value {
        Value::Exact(Decimal::new(v, 0))
    }

    /// Verifies: [DESIGN] RULES.md D29. Rows changed within bounds may match
    /// a range of an index's columns only if the bounds meet it. That holds
    /// of the range's column, and of the columns held equal before it.
    #[test]
    fn rows_within_bounds_may_match_a_range() {
        let range = |equal: Vec<Value>| Condition {
            columns: vec![0, 1],
            probe: Probe::Range { equal, low: Box::new((CompOp::Ge, n(10))), high: Box::new((CompOp::Lt, n(20))) },
        };
        let bounds = |a: (i128, i128), b: (i128, i128)| vec![Some((n(a.0), n(a.1))), Some((n(b.0), n(b.1)))];
        let alone = Condition {
            columns: vec![1],
            probe: Probe::Range { equal: Vec::new(), low: Box::new((CompOp::Ge, n(10))), high: Box::new((CompOp::Lt, n(20))) },
        };
        assert!(alone.may_match(&bounds((0, 0), (15, 30))), "overlapping");
        assert!(!alone.may_match(&bounds((0, 0), (20, 30))), "past the upper bound, exclusive");
        assert!(!alone.may_match(&bounds((0, 0), (0, 9))), "below the lower");
        assert!(range(vec![n(1)]).may_match(&bounds((0, 2), (0, 30))), "the equal column within");
        assert!(!range(vec![n(5)]).may_match(&bounds((0, 2), (0, 30))), "the equal column without");
        assert!(!alone.may_match(&[Some((n(0), n(0))), None]), "a column of no value not null");
    }

    /// Verifies: [DESIGN] RULES.md D29, D31 [X3.135-1986 §5.13, §5.15]. A
    /// conjunct of IS NULL, IS NOT NULL or IN matches a row as the predicate
    /// is true of it, and IN never matches a null. Within bounds of no null,
    /// IS NULL may match any row, IS NOT NULL a row of a value, and IN a row
    /// whose bounds hold one of its values. A conjunction matches as each
    /// conjunct does.
    #[test]
    fn conjuncts_match_as_their_predicates() {
        let null = Conjunct::Null { column: 0, not: false };
        let not_null = Conjunct::Null { column: 0, not: true };
        let listed = Conjunct::In { column: 1, values: vec![n(3), n(7)] };
        let row = vec![Value::Null, n(7)];
        assert!(null.matches(&row) && !not_null.matches(&row) && listed.matches(&row));
        assert!(!listed.matches(&vec![n(1), Value::Null]), "IN of a null");
        assert!(!listed.matches(&vec![n(1), n(5)]));
        let bounds = vec![None, Some((n(4), n(6)))];
        assert!(null.may_match(&bounds), "nulls not known");
        assert!(!not_null.may_match(&bounds), "no value in column 0");
        assert!(!listed.may_match(&bounds), "neither 3 nor 7 within 4 to 6");
        assert!(listed.may_match(&[None, Some((n(6), n(9)))]));
        // Of one column's range alone, as a block's least and greatest test it.
        let range = (n(4), n(6));
        let below = Conjunct::Condition(Condition { columns: vec![1], probe: Probe::Compare { op: CompOp::Lt, value: n(5) } });
        assert!(below.may_match_range(Some(&range)) && !below.may_match_range(None), "no value: none below");
        assert!(!listed.may_match_range(Some(&range)) && listed.may_match_range(Some(&(n(7), n(9)))));
        assert!(null.may_match_range(None) && !not_null.may_match_range(None));
        let ranged = Conjunct::Condition(Condition {
            columns: vec![1],
            probe: Probe::Range { equal: Vec::new(), low: Box::new((CompOp::Ge, n(5))), high: Box::new((CompOp::Le, n(9))) },
        });
        assert!(ranged.may_match_range(Some(&range)) && !ranged.may_match_range(Some(&(n(10), n(12)))));
        let both = Conjunction(vec![null, listed]);
        assert_eq!(both.columns(), vec![0, 1]);
        assert!(both.matches(&row) && !both.may_match(&bounds));
    }

    /// Verifies: [DESIGN] RULES.md D29. A condition of comparisons of
    /// several columns may match only if every comparison may. Either column
    /// alone can exclude a change, and closed bounds include it. A column
    /// with no bounds cannot match.
    #[test]
    fn independent_conditions_retain_each_coordinate_boundary() {
        use crate::index::ColumnComparison;
        let condition = Condition {
            columns: vec![1, 0],
            probe: Probe::Columns(vec![
                ColumnComparison { column: 0, op: CompOp::Ge, value: n(10) },
                ColumnComparison { column: 1, op: CompOp::Le, value: n(20) },
            ]),
        };
        let ranges = |x, y| vec![Some((n(x), n(x))), Some((n(y), n(y)))];
        assert!(condition.may_match(&ranges(20, 10)));
        assert!(!condition.may_match(&ranges(21, 10)));
        assert!(!condition.may_match(&ranges(20, 9)));
        assert!(!condition.may_match(&[Some((n(20), n(20)))]));
        let missing =
            Condition { columns: vec![0], probe: Probe::Columns(vec![ColumnComparison { column: 1, op: CompOp::Eq, value: n(1) }]) };
        assert!(!missing.may_match(&ranges(1, 1)));
    }

    /// Verifies: [DESIGN] RULES.md D600 (MC/DC). Spans pass over bounds that
    /// lie in their gaps, below them or above them. They do not pass over
    /// bounds that meet a span or cover a gap. No bounds match no row. Every
    /// row matches as the conjunct judges rows.
    #[test]
    fn spans_pass_over_their_gaps() {
        let spans: Arc<[(Value, Value)]> = vec![(n(10), n(20)), (n(30), n(30)), (n(50), n(60))].into();
        let told = Conjunct::Spans { column: 0, spans };
        let may = |a: i128, b: i128| told.may_match(&[Some((n(a), n(b)))]);
        assert!(!may(21, 29) && !may(31, 49) && !may(0, 9) && !may(61, 99), "in a gap, below, above");
        assert!(may(15, 16) && may(25, 30) && may(29, 31) && may(0, 99) && may(60, 70), "meeting a span");
        assert!(!told.may_match(&[None]) && !told.may_match_range(None), "no value not null");
        assert!(told.may_match_range(Some(&(n(55), n(56)))) && !told.may_match_range(Some(&(n(40), n(41)))));
        assert!(told.matches(&vec![n(25)]), "a row is judged by the join's filter");
    }

    /// Verifies: [EXTENSION] [ISO/IEC 9075-2:2023 §4.3.2] (RULES.md D1183). A
    /// conjunct compared unpadded matches a character string by its octets,
    /// with a prefix the less. It never matches a null nor another value. A
    /// block's bounds are in the padded order, so only an equality passes
    /// over a range the constant is outside. Of a range of `'a'` alone,
    /// below a tab after `'a'`, apart from `'a '` and equal to `'a '` may all
    /// match. A range of no value holds none.
    ///
    /// This is a regression test. The padded order had passed over each of
    /// those ranges.
    #[test]
    fn an_unpadded_conjunct_matches_octets_and_passes_over_by_equality_alone() {
        let told = |op: CompOp, text: &str| Conjunct::Unpadded { column: 0, op, octets: text.as_bytes().to_vec() };
        let text = |s: &str| Value::Char(s.into());
        assert!(told(CompOp::Eq, "a").matches_key(&[&text("a")]) && !told(CompOp::Eq, "a").matches_key(&[&text("a ")]));
        assert!(told(CompOp::Lt, "a ").matches_key(&[&text("a")]) && told(CompOp::Lt, "a ").matches_key(&[&text("a\t")]));
        assert!(told(CompOp::Gt, "a").matches_key(&[&text("a\t")]) && !told(CompOp::Ge, "a ").matches_key(&[&text("a")]));
        assert!(!told(CompOp::Ne, "a").matches_key(&[&Value::Null]) && !told(CompOp::Ne, "a").matches_key(&[&n(1)]));
        assert_eq!(told(CompOp::Le, "b").columns(), [0]);
        let all_a = Some((text("a"), text("a")));
        for (op, constant) in
            [(CompOp::Lt, "a\t"), (CompOp::Le, "a\t"), (CompOp::Ne, "a "), (CompOp::Gt, ""), (CompOp::Ge, "a"), (CompOp::Eq, "a ")]
        {
            assert!(told(op, constant).may_match(std::slice::from_ref(&all_a)), "{op:?} {constant:?}");
            assert!(told(op, constant).may_match_range(all_a.as_ref()), "{op:?} {constant:?}, a range");
            assert!(!told(op, constant).may_match(&[None]), "{op:?} {constant:?}, no value");
        }
        assert!(!told(CompOp::Eq, "b").may_match(std::slice::from_ref(&all_a)) && !told(CompOp::Eq, "b").may_match_range(all_a.as_ref()));
        assert!(!Conjunct::Unpadded { column: 0, op: CompOp::Eq, octets: vec![0xFF] }.may_match(std::slice::from_ref(&all_a)));
    }

    /// Verifies: [X3.135-1986 §5.11 GR1] (RULES.md D1461) a comparison of
    /// two columns matches a row as the comparison holds, never one where
    /// either is null; and rows within bounds may match it only if some
    /// value of the one's range holds to some value of the other's.
    #[test]
    fn a_comparison_of_two_columns_matches_and_passes_over_by_both_ranges() {
        let paired = |op: CompOp| Conjunct::Paired { left: 0, op, right: 1 };
        assert!(paired(CompOp::Gt).matches_key(&[&n(2), &n(1)]) && !paired(CompOp::Gt).matches_key(&[&n(1), &n(1)]));
        assert!(paired(CompOp::Le).matches_key(&[&n(1), &n(1)]) && !paired(CompOp::Ne).matches_key(&[&n(1), &Value::Null]));
        assert_eq!(paired(CompOp::Eq).columns(), [0, 1]);
        let range = |a: i128, b: i128| Some((n(a), n(b)));
        let low_high = [range(1, 5), range(5, 9)];
        for op in [CompOp::Lt, CompOp::Le, CompOp::Eq, CompOp::Ne, CompOp::Ge] {
            assert!(paired(op).may_match(&low_high), "{op:?}");
        }
        assert!(!paired(CompOp::Gt).may_match(&low_high), "below or at the other's least");
        let apart = [range(1, 4), range(5, 9)];
        assert!(!paired(CompOp::Eq).may_match(&apart) && !paired(CompOp::Ge).may_match(&apart) && paired(CompOp::Lt).may_match(&apart));
        assert!(!paired(CompOp::Ne).may_match(&[range(3, 3), range(3, 3)]) && !paired(CompOp::Lt).may_match(&[None, range(1, 2)]));
        assert!(paired(CompOp::Lt).may_match_range(None), "one column's range alone says nothing");
    }
}
