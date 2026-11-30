//! Unit tests of the built-in set functions (`functions.rs`).

use super::extremes::Extreme;
use super::*;
use crate::error::Code;
use crate::storage::{Floats, Ints, Mask};
use crate::value::{DOUBLE_PRECISION, Decimal, MAX_EXACT_PRECISION, Spelled};

/// Verifies: [X3.135-1986 §5.8 Format] MAX and MIN take an argument. Asked for
/// the type of an argumentless call, they refuse rather than panic.
#[test]
fn max_and_min_need_an_argument() {
    for max in [true, false] {
        assert_eq!(Extreme { max }.result_type(None).err().map(|e| e.code), Some(Code::SyntaxRule));
    }
}

/// Verifies: [X3.135-1986 §5.8 SR9d, GR4f] AVG of approximate values is
/// approximate, their average.
#[test]
fn approximate_average() {
    let mut avg = Avg.accumulator(DataType::Approximate { precision: DOUBLE_PRECISION, spelled: Spelled::Float });
    for x in [1.0_f64, 2.0_f64] {
        avg.update(&Value::Approx(x)).unwrap();
    }
    let Ok(Value::Approx(a)) = avg.finish() else { panic!("AVG of doubles is a double") };
    assert!((a - 1.5_f64).abs() < f64::EPSILON, "{a}");
}

/// The results of `function`'s accumulator of `result` fed `values`, at
/// `rows` or all, a value at a time and a vector at a time.
fn both_ways(function: &dyn AggregateFunction, result: DataType, (values, rows): (&[Value], Option<&[u32]>)) -> (String, String) {
    let mut one = function.accumulator(result.clone());
    let picked: Vec<&Value> = match rows {
        Some(rows) => rows.iter().filter_map(|&r| values.get(crate::storage::mask::index(r))).collect(),
        None => values.iter().collect(),
    };
    let first = picked.iter().filter(|v| !v.is_null()).try_for_each(|v| one.update(v)).and_then(|()| one.finish());
    let mut many = function.accumulator(result);
    let second = many.update_many(values, rows).and_then(|()| many.finish());
    (format!("{first:?}"), format!("{second:?}"))
}

/// Verifies: [DESIGN] RULES.md D31 [X3.135-1986 §5.8 GR1, GR4]. COUNT,
/// SUM, AVG, MAX and MIN fed a vector at a time give what they give a
/// value at a time. That holds with nulls left out, of the rows asked or
/// all, of exact values of other scales with approximate ones among them,
/// and of a sum out of range refused alike. COUNT(*) counts rows given at
/// once.
#[test]
fn set_functions_fed_vectors_total_as_values() {
    let exact = |u: i128, s: u32| Value::Exact(Decimal::new(u, s));
    let mixed = vec![exact(15, 1), Value::Null, exact(-3, 0), exact(250, 2), Value::Approx(0.5_f64), exact(7, 0), Value::Null];
    let numbers = DataType::Exact { precision: MAX_EXACT_PRECISION, scale: 2, spelled: Spelled::Numeric };
    let approx = DataType::Approximate { precision: DOUBLE_PRECISION, spelled: Spelled::Float };
    let functions: [(&dyn AggregateFunction, DataType); 5] = [
        (&Count, numbers.clone()),
        (&Sum, approx.clone()),
        (&Avg, approx),
        (&Extreme { max: true }, numbers.clone()),
        (&Extreme { max: false }, numbers.clone()),
    ];
    let exacts: Vec<Value> = mixed.iter().filter(|v| !matches!(v, Value::Approx(_))).cloned().collect();
    for (function, result) in functions {
        for values in [&mixed, &exacts] {
            for rows in [None, Some(&[0_u32, 2, 3, 6][..]), Some(&[][..])] {
                let (one, many) = both_ways(function, result.clone(), (values, rows));
                assert_eq!(one, many, "{} of {values:?} at {rows:?}", function.name());
            }
        }
    }
    // Three of 5 × 10^37 sum past 38 digits.
    let huge = vec![exact(5_i128.checked_mul(10_i128.pow(37)).unwrap(), 0); 3];
    let (one, many) = both_ways(&Sum, numbers.clone(), (&huge, None));
    assert!(one.contains("Err") && one == many, "out of range alike: {many}");
    let mut count = Count.accumulator(numbers);
    count.update_rows(4).unwrap();
    count.update(&Value::Null).unwrap();
    assert_eq!(count.finish().unwrap().to_string(), "5");
}

/// An accumulator of a plug-in's, of `update` and `finish` alone.
struct Listed(Vec<String>);

impl Accumulator for Listed {
    fn update(&mut self, v: &Value) -> Result<()> {
        self.0.push(v.to_string());
        Ok(())
    }
    fn finish(&self) -> Result<Value> {
        Ok(Value::Char(self.0.join(",").into()))
    }
}

/// Verifies: [DESIGN] RULES.md D31, extensibility. An accumulator that
/// gives only `update` is fed a vector, or rows counted, a value at a
/// time, nulls left out, of the rows asked.
#[test]
fn an_accumulator_of_update_alone_is_fed_vectors() {
    let one = Value::Exact(Decimal::new(1, 0));
    let mut listed = Listed(Vec::new());
    listed.update_many(&[one.clone(), Value::Null, Value::Char("b".into())], None).unwrap();
    listed.update_many(&[one, Value::Char("c".into())], Some(&[1])).unwrap();
    listed.update_rows(2).unwrap();
    assert_eq!(listed.finish().unwrap().to_string(), "1,b,c,NULL,NULL");
}

/// Verifies: [DESIGN] RULES.md D31 [X3.135-1986 §5.8 GR1, GR4, §5.9 SR5].
/// COUNT, SUM, AVG, MAX and MIN fed approximate numbers as a vector
/// (`Floats`) give what they give a value at a time. That holds with nulls
/// left out, of the rows asked or all, of -0 and 0 alike, and after a sum
/// begun. A sum out of range is refused alike, as it is finished.
#[test]
fn set_functions_fed_floats_total_as_values() {
    let numbers = vec![1.5_f64, 0.0_f64, -2.25_f64, 0.1_f64, -0.0_f64, 7.0_f64, 0.0_f64];
    let nulls = vec![false, true, false, false, false, false, true];
    let floats = Floats::new(numbers, Some(nulls.into()));
    let approx = DataType::Approximate { precision: DOUBLE_PRECISION, spelled: Spelled::Float };
    let functions: [&dyn AggregateFunction; 5] = [&Count, &Sum, &Avg, &Extreme { max: true }, &Extreme { max: false }];
    for function in functions {
        for rows in [None, Some(&[0_u32, 2, 3, 4][..]), Some(&[1_u32, 6][..])] {
            let mut by_values = function.accumulator(approx.clone());
            by_values.update(&Value::Approx(10.0_f64)).unwrap();
            by_values.update_many(floats.values(), rows).unwrap();
            let mut by_floats = function.accumulator(approx.clone());
            by_floats.update(&Value::Approx(10.0_f64)).unwrap();
            by_floats.update_floats(&floats, rows).unwrap();
            assert_eq!(format!("{:?}", by_values.finish()), format!("{:?}", by_floats.finish()), "{} at {rows:?}", function.name());
        }
    }
    let huge = Floats::new(vec![f64::MAX, f64::MAX], None);
    let mut sum = Sum.accumulator(approx.clone());
    sum.update_floats(&huge, None).unwrap();
    let mut by_values = Sum.accumulator(approx);
    by_values.update_many(huge.values(), None).unwrap();
    let refused = sum.finish().err().map(|e| e.code);
    assert_eq!(refused, by_values.finish().err().map(|e| e.code));
    assert!(refused.is_some(), "out of range");
}

/// The result of `function`'s accumulator of `result` fed `values` whole,
/// and of one fed those before `at` that merged the state of one fed the
/// rest.
fn merged(function: &dyn AggregateFunction, result: DataType, values: &[Value], at: usize) -> (String, String) {
    let (mut all, mut before, mut after) =
        (function.accumulator(result.clone()), function.accumulator(result.clone()), function.accumulator(result));
    all.update_many(values, None).unwrap();
    before.update_many(&values[..at], None).unwrap();
    after.update_many(&values[at..], None).unwrap();
    let mut state = Vec::new();
    assert!(after.write_state(&mut state));
    before.merge(&state).unwrap();
    (format!("{:?}", all.finish()), format!("{:?}", before.finish()))
}

/// Verifies: [DESIGN] RULES.md D53, D15 [ISO/IEC 9075:1992 §6.5 GR2b].
/// COUNT, SUM, AVG, MAX and MIN of exact numbers, and SUM and AVG of
/// intervals, write their states, and one that merges another's gives
/// what one given every value gives, wherever the values are split. A sum
/// on the way past 18 digits is not judged, nor a total past them until
/// it is finished. MAX and MIN of ties keep the value given first, 'a'
/// before 'a  '. SUM and AVG of approximate numbers, MAX and MIN of a
/// plug-in's type, and a plug-in's accumulator by default write none. A
/// state not the function's own is refused, SQLCODE -916.
#[test]
fn set_functions_merge_their_states_as_their_values() {
    use crate::value::datetime::Field;
    use crate::value::interval::{Interval, Qualifier, unit};
    use crate::value::types::{ExtensionType, TypeParams, UNREGISTERED_KIND};
    let exact = |u: i128| Value::Exact(Decimal::new(u, 2_u32));
    let most = crate::value::pow10(18_u32).unwrap() - 1_i128;
    let numbers = [exact(most), exact(1_i128), Value::Null, exact(-1_i128), exact(-250_i128), exact(7_i128)];
    let money = DataType::Exact { precision: MAX_EXACT_PRECISION, scale: 2, spelled: Spelled::Numeric };
    let functions: [&dyn AggregateFunction; 5] = [&Count, &Sum, &Avg, &Extreme { max: true }, &Extreme { max: false }];
    for function in functions {
        for at in 0..=numbers.len() {
            let (all, split) = merged(function, money.clone(), &numbers, at);
            assert_eq!(all, split, "{} split at {at}", function.name());
        }
    }
    let past = [exact(most), exact(most)];
    assert_eq!(merged(&Sum, money.clone(), &past, 1_usize).1, merged(&Sum, money.clone(), &past, 0_usize).0, "judged as finished");
    let q = Qualifier::new(Field::Day, Field::Day, 9, 0);
    let days = |n: i128| Value::Interval(Interval { units: n * unit(Field::Day), qualifier: q });
    let intervals = [days(999_999_999_i128), days(1_i128), days(-1_i128)];
    let sums: [&dyn AggregateFunction; 2] = [&Sum, &Avg];
    for function in sums {
        let (all, split) = merged(function, DataType::Interval(q), &intervals, 1_usize);
        assert_eq!(all, split, "{} of intervals", function.name());
    }
    let ties = [Value::Char("a".into()), Value::Char("a  ".into())];
    let text = DataType::varying(3);
    assert_eq!(merged(&Extreme { max: true }, text, &ties, 1_usize).1, "Ok(Char(\"a\"))");
    let double = DataType::Approximate { precision: DOUBLE_PRECISION, spelled: Spelled::Float };
    let mut none = Vec::new();
    assert!(!Sum.accumulator(double.clone()).write_state(&mut none) && !Avg.accumulator(double).write_state(&mut none));
    let point = DataType::Extension(ExtensionType { kind: &UNREGISTERED_KIND, params: TypeParams::default() });
    assert!(!Extreme { max: true }.accumulator(point).write_state(&mut none));
    assert!(!Listed(Vec::new()).write_state(&mut none));
    assert_eq!(none.len(), 0_usize, "nothing written");
    assert_eq!(Listed(Vec::new()).merge(&[]).err().map(|e| e.code), Some(Code::Corrupt));
    for function in functions {
        let refused = function.accumulator(money.clone()).merge(&[0xff_u8]).err().map(|e| e.code);
        assert_eq!(refused, Some(Code::Corrupt), "{}", function.name());
    }
}

/// Verifies: [DESIGN] RULES.md D31 [X3.135-1986 §5.8 GR1, GR4]. SUM, AVG,
/// MAX and MIN fed integers known as runs, a run's value taken once times
/// its rows not null, give what they give of the same integers one by
/// one. That holds of all rows and of some, with nulls among the runs or
/// not, and of a sum of runs at the extremes of 64 bits.
#[test]
fn set_functions_fed_runs_total_as_each() {
    let numbers = DataType::Exact { precision: MAX_EXACT_PRECISION, scale: 2, spelled: Spelled::Numeric };
    let units: Vec<i64> = [-4, -4, 2, 2, 2, 9].to_vec();
    let functions: [&dyn AggregateFunction; 5] = [&Count, &Sum, &Avg, &Extreme { max: true }, &Extreme { max: false }];
    let fed = |function: &dyn AggregateFunction, ints: &Ints, rows: Option<&[u32]>| {
        let mut accumulator = function.accumulator(numbers.clone());
        format!("{:?}", accumulator.update_ints(ints, rows, &crate::kernels::Portable).and_then(|()| accumulator.finish()))
    };
    for nulls in [None, Some(vec![true, false, false, true, false, true].into())] {
        let plain = Ints::new(units.clone(), 2, nulls.clone());
        let runs = Ints::new(units.clone(), 2, nulls).with_runs(vec![2, 5, 6]);
        for function in functions {
            for rows in [None, Some(&[0_u32, 3, 5][..]), Some(&[2_u32, 4][..]), Some(&[][..])] {
                assert_eq!(fed(function, &runs, rows), fed(function, &plain, rows), "{} at {rows:?}", function.name());
            }
        }
    }
    let big = vec![i64::MAX; 4];
    let huge = |ints: Ints| fed(&Sum, &ints, None);
    let (by_runs, each) = (huge(Ints::new(big.clone(), 0, None).with_runs(vec![4])), huge(Ints::new(big, 0, None)));
    assert_eq!(by_runs, each, "within 128 bits alike");
}

/// The result, or error's code, of `function` begun at `start` and fed
/// `ints` by the portable kernels, or as values one by one.
fn fed_from(function: &dyn AggregateFunction, start: Option<&Value>, ints: &Ints, by_kernels: bool) -> String {
    let numbers = DataType::Exact { precision: MAX_EXACT_PRECISION, scale: 2, spelled: Spelled::Numeric };
    let mut acc = function.accumulator(numbers);
    let begun = start.map_or(Ok(()), |v| acc.update(v));
    let fed = begun.and_then(|()| {
        if by_kernels { acc.update_ints(ints, None, &crate::kernels::Portable) } else { acc.update_many(ints.values(), None) }
    });
    format!("{:?}", fed.and_then(|()| acc.finish()).map_err(|e| e.code))
}

/// Verifies: [DESIGN] RULES.md D570 [X3.135-1986 §5.8 GR1]. SUM, AVG, MAX
/// and MIN fed integers summed and compared by the kernels give what they
/// give fed the same values one by one. Nulls are left out though their
/// units are not 0, a total started near the 128-bit bound is added in
/// turn, and its overflow is raised alike.
#[test]
fn set_functions_fed_by_kernels_total_as_each() {
    let functions: [&dyn AggregateFunction; 5] = [&Count, &Sum, &Avg, &Extreme { max: true }, &Extreme { max: false }];
    // The values sum within 18 digits, so a total wrong by a null's unit
    // would not be out of range alike.
    let big = 92_233_720_368_547_758_i64;
    let units: Vec<i64> = vec![7, -big, 3, big, -12, 40, big, 5];
    let some_null: Mask = vec![false, true, false, true, false, false, false, true].into();
    let starts = [None, Some(Value::Exact(Decimal::new(1_i128 << 126, 2))), Some(Value::Exact(Decimal::new(i128::MAX - 3, 2)))];
    for (start, nulls) in starts.iter().flat_map(|s| [(s, None), (s, Some(some_null.clone()))]) {
        let ints = Ints::new(units.clone(), 2, nulls);
        for function in functions {
            let (by_kernels, each) = (fed_from(function, start.as_ref(), &ints, true), fed_from(function, start.as_ref(), &ints, false));
            assert_eq!(by_kernels, each, "{} from {start:?}", function.name());
        }
    }
}

/// Verifies: [DESIGN] RULES.md D570 [ISO/IEC 9075:1992 §6.5 GR2b iv]. A
/// SUM begun near the 128-bit bound adds integers whose total is small
/// one by one, as the values are, so a partial sum past the bound raises
/// as theirs does, not passed over by the kernels' total.
#[test]
fn a_sum_near_the_bound_overflows_as_each() {
    let near = Value::Exact(Decimal::new(i128::MAX - 3, 2));
    let ints = Ints::new(vec![10, -10], 2, None);
    assert_eq!(fed_from(&Sum, Some(&near), &ints, true), fed_from(&Sum, Some(&near), &ints, false));
}
