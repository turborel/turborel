//! Unit tests of the share of rows a test of emptiness keeps.

use std::sync::Arc;

use super::selectivity;
use crate::functions::ScalarRef;
use crate::geometry::{Geometry, GeometryFunction};
use crate::logical::{Cond, Expr};
use crate::physical::CostModel;
use crate::physical::estimate::Known;
use crate::stats::{ColumnStats, EnvelopeBuilder, TableStats};
use crate::value::{CompOp, Decimal, Value};

/// `ST_ISEMPTY(#0) = truth`.
fn is_empty(truth: i128) -> Cond {
    let call = Expr::Call(ScalarRef(Arc::new(GeometryFunction::IsEmpty)), vec![Expr::Column(0)]);
    Cond::Compare(call, CompOp::Eq, Expr::Const(Value::Exact(Decimal::new(truth, 0))))
}

/// The statistics of a column of `empty` empty values among `points`
/// points, a tenth of the rows null.
fn stats(empty: u32, points: u32) -> TableStats {
    let mut builder = EnvelopeBuilder::keeping(100);
    for n in 0..points {
        builder.add(&Geometry::point(f64::from(n), 0.0_f64, 0).unwrap());
    }
    for _ in 0..empty {
        builder.add(&Geometry::from_wkt("POINT EMPTY", 0).unwrap());
    }
    let envelopes = builder.finish().map(Box::new);
    TableStats { columns: vec![ColumnStats { nulls: 0.1_f64, envelopes, ..ColumnStats::default() }], ..TableStats::default() }
}

/// Verifies: [DESIGN] RULES.md D137. ST_IsEmpty of a column compared with
/// 1 keeps the share of the non-null values its envelope statistics count
/// empty, and compared with 0 the rest, so the estimate follows the
/// statistics. Without them it is the range guess.
#[test]
fn emptiness_is_estimated_from_the_envelopes() {
    let cost = CostModel::default();
    for (empty, points) in [(1_u32, 3_u32), (3, 1), (0, 4)] {
        let gathered = stats(empty, points);
        let known = Known { stats: Some(&gathered), cost: &cost };
        let share = f64::from(empty) / f64::from(empty + points);
        assert!((selectivity(&is_empty(1), known) - share * 0.9_f64).abs() < 1.0e-9_f64, "{empty} of {points}");
        assert!((selectivity(&is_empty(0), known) - (1.0_f64 - share) * 0.9_f64).abs() < 1.0e-9_f64, "{empty} of {points}");
    }
    let unknown = Known { stats: None, cost: &cost };
    let guessed = cost.range_selectivity * (1.0_f64 - cost.null_fraction);
    assert!((selectivity(&is_empty(1), unknown) - guessed).abs() < 1.0e-9_f64);
}
