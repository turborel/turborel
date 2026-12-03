//! A nearest read in a part's bytes (RULES.md D1579, R-TEST-1). Each of
//! its fields, an approximate read's of every strategy and none, and a
//! scale or none, is read back as written, its measure's operand placed.

use super::{database, name, round_trip, state_of};
use crate::functions::ScalarRef;
use crate::logical::{Cond, Expr, SearchTarget, Strategy};
use crate::physical::{ApproximateRead, NearestRead, Plan};
use crate::value::{CompOp, Value};

/// A nearest read of U by its index, of `approximate` and `scale`, its
/// measure `distance`'s call.
fn read(distance: &ScalarRef, approximate: Option<ApproximateRead>, scale: Option<(f64, f64)>) -> Plan {
    let measure = Expr::Call(
        distance.clone(),
        vec![Expr::Column(1), Expr::Const(Value::Char("[1, 2]".into())), Expr::Const(Value::Char("DOT".into()))],
    );
    Plan::Nearest(Box::new(NearestRead {
        table: name("U"),
        index: "UK".into(),
        position: 1,
        method: "btree".into(),
        columns: vec![0, 1],
        located: true,
        width: 2,
        measure,
        descending: true,
        condition: Some(Cond::Compare(Expr::Column(0), CompOp::Gt, Expr::Const(Value::Approx(2.5)))),
        first: 7,
        detail: "near".into(),
        cost: 4.5_f64,
        rows: 1_000.0_f64,
        cut: None,
        approximate,
        scale,
    }))
}

/// Verifies: [DESIGN] RULES.md D1579. A nearest read, certified or
/// approximate of each strategy, its target's every field given or none,
/// a scale or none, a condition, is read back as written.
#[test]
fn a_nearest_read_is_read_back() {
    let (db, _a) = database();
    let st = state_of(&db);
    let asked = |strategy, given: bool| ApproximateRead {
        metric: "DOT".into(),
        target: if given {
            SearchTarget { accuracy: Some(90), search_list: Some(40), beam_width: Some(4), probes: Some(8) }
        } else {
            SearchTarget { accuracy: None, search_list: None, beam_width: None, probes: None }
        },
        strategy,
        selectivity: 0.25_f64,
        fallback: given,
    };
    // The function the state holds, as a member finds it by its name.
    let distance = st.functions.scalar("VECTOR_DISTANCE").unwrap();
    round_trip(&st, &read(&distance, None, None));
    round_trip(&st, &read(&distance, None, Some((1.0_f64, 1_000.0_f64))));
    for (strategy, given) in [(Strategy::Pre, true), (Strategy::In, false), (Strategy::Post, true)] {
        round_trip(&st, &read(&distance, Some(asked(strategy, given)), None));
    }
}
