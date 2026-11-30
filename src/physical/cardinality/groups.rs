//! \[DESIGN\] Groups estimated (RULES.md D370). Of grouping columns
//! c1..ck over n input rows, the distinct combinations D are the product
//! of each column's distinct values, at most the rows of their table if
//! one table has them all, or, if an index's key is exactly those columns,
//! the distinct keys its sketch counts, which is that set's distinct
//! count, correlation and all. The groups n rows fall into are then
//! D(1 - (1 - 1/D)^n), Cardenas' formula ("Analysis and Performance of
//! Inverted Data Base Structures", 1975). This is the distinct values n
//! draws from D equally likely ones meet, at most n and, of one row, one. Of
//! every row of the one table that has the columns, n is no sample but the
//! whole, and the groups are D itself, at most n, so a grouping by a key
//! of its whole table is all its rows, not the 63% the formula gives of
//! n = D.

use super::lineage::{Over, one_table};
use super::{Card, Estimates};
use crate::catalog::QualifiedName;
use crate::logical::LogicalPlan;
use crate::storage::cost_of;

/// The distinct values `n` rows drawn from `distinct` equally likely
/// ones are expected to meet. They are none of no rows, one of one, and at
/// most `n`.
pub(in crate::physical) fn cardenas(distinct: f64, n: f64) -> f64 {
    if n.is_nan() || n < 1.0_f64 {
        return 0.0_f64;
    }
    // The count is the greatest finite number at most, so a product of
    // distinct counts past every number is still one the formula multiplies
    // by. A count that is no number is taken as one value.
    let d = if distinct.is_nan() { 1.0_f64 } else { distinct.clamp(1.0_f64, f64::MAX) };
    // 1 - (1 - 1/d)^n as -expm1(n ln(1 - 1/d)), which keeps the digits of
    // a value near nothing (RULES.md D1200). The power itself rounds to 1
    // once d is past 2^53 times n, and the groups to none.
    let met = -((-1.0_f64 / d).ln_1p() * n).exp_m1();
    (d * met).clamp(1.0_f64, n)
}

impl Estimates<'_> {
    /// The card of a grouping by `groups` of `input`, with `seeds` groups
    /// made before any row (the empty grouping sets'). It is one row of no
    /// grouping column, even of no input row.
    pub(super) fn grouped(&self, groups: &[usize], seeds: usize, input: &LogicalPlan, depth: usize) -> Card {
        let seeded = cost_of(seeds);
        if groups.is_empty() {
            return Card::exact(seeded.max(1.0_f64));
        }
        let n = self.card_at(input, depth);
        let rows = self.groups(input, groups, n.rows) + seeded;
        Card { rows, upper: n.upper + seeded }
    }

    /// The groups `n` rows of `input` fall into by its columns `columns`.
    /// Of the whole of the one table that has them, they are their distinct
    /// combinations, else Cardenas' formula of them.
    pub(super) fn groups(&self, input: &LogicalPlan, columns: &[usize], n: f64) -> f64 {
        let (distinct, table_rows) = self.combinations(input, columns);
        if let Some(whole) = table_rows
            && n >= whole
        {
            return distinct.min(n).max(n.min(1.0_f64));
        }
        cardenas(distinct, n)
    }

    /// \[DESIGN\] (RULES.md D1278) The groups `rows` rows of `input` fall
    /// into by its columns `columns`, as `groups` estimates them. It is asked
    /// of the rows of a plan built of `input`, where they are not the rows
    /// the estimator counts of it.
    pub(in crate::physical) fn groups_of(&self, input: &LogicalPlan, columns: &[usize], rows: f64) -> f64 {
        self.asked(|| self.groups(input, columns, rows))
    }

    /// The distinct combinations of `input`'s columns `columns`, and the
    /// rows of the one table that has them all, if one does.
    fn combinations(&self, input: &LogicalPlan, columns: &[usize]) -> (f64, Option<f64>) {
        let product = columns.iter().map(|&c| self.grouped_distinct(input, c, 0).max(1.0_f64)).product::<f64>();
        let Some((table, places)) = one_table(Over::One(input), columns) else { return (product, None) };
        let mut keys: Vec<usize> = places.iter().map(|&(_, place)| place).collect();
        keys.sort_unstable();
        keys.dedup();
        let rows = self.table_rows(table);
        let capped = product.min(rows.unwrap_or(product).max(1.0_f64));
        (self.sketched(table, &keys).unwrap_or(capped), rows)
    }

    /// The distinct keys an index of `table` whose key is exactly the
    /// columns `keys`, sorted, counts, if one does and knows.
    pub(super) fn sketched(&self, table: &QualifiedName, keys: &[usize]) -> Option<f64> {
        let db = self.db();
        let exact = |columns: &[usize]| {
            let mut sorted = columns.to_vec();
            sorted.sort_unstable();
            sorted == keys
        };
        let indexes = db.catalog.indexes(table);
        let ix = indexes.iter().find(|ix| !ix.is_collated() && !db.building.contains(&ix.name) && exact(&ix.columns))?;
        let found = std::sync::Arc::clone(db.index_of(&ix.name).ok()?);
        self.seen().table_keys(db, (table, &ix.name), &*found)
    }
}
