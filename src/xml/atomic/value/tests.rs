//! Tests of the value spaces, their equality, order, canonical forms,
//! lengths and digits.

use std::cmp::Ordering;

use super::*;

/// An atomic value of `kind` written `lexical`.
fn of(kind: AtomicType, lexical: &str) -> Atomic {
    Atomic::new(kind, lexical)
}

/// The order of the values of `kind` written `a` and `b`.
fn order(kind: AtomicType, a: &str, b: &str) -> Option<Ordering> {
    compare(&of(kind, a), &of(kind, b))
}

/// Verifies: [ISO/IEC 9075-14:2006 draft §3.1.3.2] [Schema2 §2.3.1,
/// §3.2.3.2, §3.2.4.2, §3.2.7.2, §3.2.8.2, §3.3.13.2, §3.3.14.2] the
/// canonical representation of a value. A decimal has its period and an
/// integer has none. The zero of `xs:nonPositiveInteger` is -0. A float
/// has its mantissa and exponent. A date and time or a time is in UTC with
/// Z. Any other value is its string.
#[test]
fn canonical_representations() {
    let cases = [
        (AtomicType::Decimal, "12.50", "12.5"),
        (AtomicType::Decimal, "12", "12.0"),
        (AtomicType::Decimal, "-.5", "-0.5"),
        (AtomicType::Integer, "+012", "12"),
        (AtomicType::NonPositiveInteger, "0", "-0"),
        (AtomicType::NonPositiveInteger, "-3", "-3"),
        (AtomicType::Float, "100", "1.0E2"),
        (AtomicType::Double, "0", "0.0E0"),
        (AtomicType::Double, "-0", "-0.0E0"),
        (AtomicType::Double, "NaN", "NaN"),
        (AtomicType::Double, "1.25E-7", "1.25E-7"),
        (AtomicType::DateTime, "2020-01-02T03:04:05+05:00", "2020-01-01T22:04:05Z"),
        (AtomicType::DateTime, "2020-01-02T03:04:05", "2020-01-02T03:04:05"),
        (AtomicType::Time, "01:00:00+02:00", "23:00:00Z"),
        (AtomicType::Date, "2020-01-02+05:00", "2020-01-02+05:00"),
        (AtomicType::Base64Binary, "AQID", "AQID"),
        (AtomicType::Duration, "P1Y", "P1Y"),
        (AtomicType::String, " a ", " a "),
        (AtomicType::Decimal, "x", "x"),
    ];
    for (kind, text, expected) in cases {
        assert_eq!(canonical(&of(kind, text)), expected, "{text} as {}", kind.name());
    }
}

/// Verifies: [ISO/IEC 9075-14:2006 draft §3.1.3.45] [Schema2 §3.2.3,
/// §3.2.4, §4.2.1, §4.2.2] equality and the total orders. Decimals and
/// integers are one value space, ordered by sign and size. Floats have -0
/// below 0, and NaN equal to itself and above INF. Values of different
/// primitive types are never ordered.
#[test]
fn equality_and_the_total_orders() {
    assert_eq!(compare(&of(AtomicType::Decimal, "1.50"), &of(AtomicType::Integer, "2")), Some(Ordering::Less));
    assert!(equal(&of(AtomicType::Decimal, "2.0"), &of(AtomicType::Byte, "2")));
    assert_eq!(order(AtomicType::Decimal, "-3", "2"), Some(Ordering::Less));
    assert_eq!(order(AtomicType::Decimal, "-3", "-2.5"), Some(Ordering::Less));
    assert_eq!(order(AtomicType::Decimal, "0.51", "0.6"), Some(Ordering::Less));
    assert_eq!(order(AtomicType::Decimal, "10", "9.99"), Some(Ordering::Greater));
    assert_eq!(order(AtomicType::Decimal, "-0", "0"), Some(Ordering::Equal));
    assert_eq!(compare(&of(AtomicType::Float, "1"), &of(AtomicType::Double, "1")), None);
    assert_eq!(order(AtomicType::Double, "NaN", "NaN"), Some(Ordering::Equal));
    assert_eq!(order(AtomicType::Double, "NaN", "INF"), Some(Ordering::Greater));
    assert_eq!(order(AtomicType::Double, "-INF", "NaN"), Some(Ordering::Less));
    assert_eq!(order(AtomicType::Double, "-0", "0"), Some(Ordering::Less));
}

/// Verifies: [ISO/IEC 9075-14:2006 draft §3.1.3.45] [Schema2 §4.2.1,
/// §4.2.2] a value of a type with no order is equal to the same value of
/// the same primitive type alone, and is never otherwise ordered.
#[test]
fn equality_without_order() {
    assert_eq!(order(AtomicType::String, "a", "a"), Some(Ordering::Equal));
    assert_eq!(order(AtomicType::String, "a", "b"), None);
    assert_eq!(compare(&of(AtomicType::String, "a"), &of(AtomicType::AnyUri, "a")), None);
    assert_eq!(compare(&of(AtomicType::String, "a"), &of(AtomicType::Token, "a")), Some(Ordering::Equal));
    assert_eq!(compare(&of(AtomicType::String, "a"), &of(AtomicType::UntypedAtomic, "a")), None);
    assert!(equal(&of(AtomicType::Boolean, "1"), &of(AtomicType::Boolean, "true")));
    assert!(equal(&of(AtomicType::HexBinary, "0fb7"), &of(AtomicType::HexBinary, "0FB7")));
    assert!(!equal(&of(AtomicType::HexBinary, "0FB7"), &of(AtomicType::Base64Binary, "D7c=")));
    assert_eq!(order(AtomicType::Decimal, "x", "1"), None);
}

/// Verifies: [ISO/IEC 9075-14:2006 draft §3.1.3.45] [Schema2 §3.2.7.3,
/// §3.2.8, §3.2.9, §3.2.10 to §3.2.14] the partial order of dates and
/// times. They are ordered by instants in UTC when both or neither have a
/// time zone. Else the order is determinate only beyond fourteen hours,
/// as in the examples of §3.2.7.3. The Gregorian types are ordered by
/// their starting instants.
#[test]
fn the_partial_order_of_dates_and_times() {
    let dt = |a, b| order(AtomicType::DateTime, a, b);
    assert_eq!(dt("2000-01-15T00:00:00", "2000-02-15T00:00:00"), Some(Ordering::Less));
    assert_eq!(dt("2000-01-15T12:00:00", "2000-01-16T12:00:00Z"), Some(Ordering::Less));
    assert_eq!(dt("2000-01-16T12:00:00Z", "2000-01-15T12:00:00"), Some(Ordering::Greater));
    assert_eq!(dt("2000-01-01T12:00:00", "1999-12-31T23:00:00Z"), None);
    assert_eq!(dt("2000-01-16T12:00:00", "2000-01-16T12:00:00Z"), None);
    assert_eq!(dt("2000-01-16T00:00:00", "2000-01-16T12:00:00Z"), None);
    assert_eq!(dt("2000-03-04T23:00:00+03:00", "2000-03-04T20:00:00Z"), Some(Ordering::Equal));
    assert_eq!(order(AtomicType::Time, "12:00:00+01:00", "11:00:00Z"), Some(Ordering::Equal));
    assert_eq!(order(AtomicType::Time, "23:00:00Z", "01:00:00+02:00"), Some(Ordering::Greater));
    assert_eq!(order(AtomicType::Date, "2000-01-02+05:00", "2000-01-02Z"), Some(Ordering::Less));
    assert_eq!(order(AtomicType::GYear, "2000", "2001"), Some(Ordering::Less));
    assert_eq!(order(AtomicType::GMonthDay, "--02-29", "--03-01"), Some(Ordering::Less));
    assert_eq!(order(AtomicType::GDay, "---05Z", "---05"), None);
    assert_eq!(compare(&of(AtomicType::Date, "2000-01-01"), &of(AtomicType::DateTime, "2000-01-01T00:00:00")), None);
}

/// Verifies: [ISO/IEC 9075-14:2006 draft §3.1.3.45] [Schema2 §3.2.6.2,
/// Appendix E] [XQueryFO §10.4.7] the partial order of durations, by
/// adding each to four dateTimes. The cases are the table of §3.2.6.2, a
/// year against days and months against days. Less at two of them and
/// greater at the others is indeterminate. Durations of the same months
/// and seconds are equal.
#[test]
fn the_partial_order_of_durations() {
    let d = |a, b| order(AtomicType::Duration, a, b);
    let table = [
        ("P1Y", "P364D", Some(Ordering::Greater)),
        ("P1Y", "P365D", None),
        ("P1Y", "P366D", None),
        ("P1Y", "P367D", Some(Ordering::Less)),
        ("P1M", "P27D", Some(Ordering::Greater)),
        ("P1M", "P28D", None),
        ("P1M", "P31D", None),
        ("P1M", "P32D", Some(Ordering::Less)),
        ("P5M", "P149D", Some(Ordering::Greater)),
        ("P5M", "P150D", None),
        ("P5M", "P153D", None),
        ("P5M", "P154D", Some(Ordering::Less)),
        ("PT24H", "P1D", Some(Ordering::Equal)),
        ("P1Y", "P12M", Some(Ordering::Equal)),
        ("-P1D", "PT1S", Some(Ordering::Less)),
        ("P1Y1D", "P1Y", Some(Ordering::Greater)),
        ("P1M", "P30DT12H", None),
    ];
    for (a, b, expected) in table {
        assert_eq!(d(a, b), expected, "{a} against {b}");
    }
    assert_eq!(compare(&of(AtomicType::YearMonthDuration, "P1Y"), &of(AtomicType::DayTimeDuration, "P400D")), Some(Ordering::Less));
    assert_eq!(order(AtomicType::DayTimeDuration, "PT1S", "PT0.5S"), Some(Ordering::Greater));
}

/// Verifies: [ISO/IEC 9075-14:2006 draft §9.5 GR8a, GR8b, GR8c] [Schema2
/// §4.3.1, §4.3.11.3, §4.3.12.3] the units the facets count. They are the
/// characters of a string or URI and the octets of binary data, and none
/// of a QName. A decimal has total and fraction digits.
#[test]
fn lengths_and_digits() {
    assert_eq!(length(&of(AtomicType::String, "abç")), Some(3));
    assert_eq!(length(&of(AtomicType::AnyUri, "http://x")), Some(8));
    assert_eq!(length(&of(AtomicType::HexBinary, "0FB7")), Some(2));
    assert_eq!(length(&of(AtomicType::Base64Binary, "AQID")), Some(3));
    assert_eq!(length(&of(AtomicType::QName, "a:b")), None);
    assert_eq!(length(&of(AtomicType::Decimal, "1")), None);
    assert_eq!(digits(&of(AtomicType::Decimal, "0.00123")), Some((5, 5)));
    assert_eq!(digits(&of(AtomicType::Decimal, "120")), Some((3, 0)));
    assert_eq!(digits(&of(AtomicType::Decimal, "-12.50")), Some((3, 1)));
    assert_eq!(digits(&of(AtomicType::Integer, "0")), Some((1, 0)));
    assert_eq!(digits(&of(AtomicType::String, "1")), None);
}

/// Verifies: [ISO/IEC 9075-14:2006 draft §6.6 GR4j] [XQueryDM §3.3.3]
/// [XQueryFO §11.2.1] two qualified names are equal if their namespace
/// URIs and local names are, whatever their prefixes; a name of no
/// namespace equals none in one.
#[test]
fn qualified_names_are_equal_by_namespace_and_local_name() {
    let a = Atomic::qname(Some("http://e.org/"), "a:x");
    assert!(equal(&a, &Atomic::qname(Some("http://e.org/"), "b:x")));
    assert!(equal(&a, &Atomic::qname(Some("http://e.org/"), "x")));
    assert!(!equal(&a, &Atomic::qname(Some("http://f.org/"), "a:x")));
    assert!(!equal(&a, &Atomic::qname(None, "x")));
    assert!(!equal(&a, &Atomic::qname(Some("http://e.org/"), "a:y")));
    assert!(equal(&Atomic::qname(None, "x"), &Atomic::qname(Some(""), "x")));
}

/// Verifies: [ISO/IEC 9075-14:2006 draft §10.22] [Schema2 §4.2.1,
/// §3.2.3, §3.2.4, §3.2.6.2, §3.2.7.3] two values have one equality key
/// exactly when they are equal. That holds of decimals and integers of
/// one value, zero and its minus, not-a-number and itself, and the two
/// zeros of a float, which differ. It holds of dates and times of one
/// instant in different time zones, and of one with a time zone and one
/// without, which differ. It holds of durations, of a string and a URI of
/// the same characters, which differ, and of qualified names.
#[test]
fn equality_keys_agree_with_equality() {
    let qname = |uri: &str, lexical: &str| Atomic::qname(Some(uri), lexical);
    let pairs = [
        (of(AtomicType::Integer, "1"), of(AtomicType::Decimal, "1.00")),
        (of(AtomicType::Decimal, "012.50"), of(AtomicType::Decimal, "12.5")),
        (of(AtomicType::NonPositiveInteger, "-0"), of(AtomicType::Integer, "0")),
        (of(AtomicType::Double, "NaN"), of(AtomicType::Double, "NaN")),
        (of(AtomicType::Float, "0"), of(AtomicType::Float, "-0")),
        (of(AtomicType::DateTime, "2026-01-01T12:00:00Z"), of(AtomicType::DateTime, "2026-01-01T13:00:00+01:00")),
        (of(AtomicType::DateTime, "2026-01-01T12:00:00Z"), of(AtomicType::DateTime, "2026-01-01T12:00:00")),
        (of(AtomicType::Duration, "P1Y"), of(AtomicType::YearMonthDuration, "P12M")),
        (of(AtomicType::Duration, "P1M"), of(AtomicType::Duration, "P30D")),
        (of(AtomicType::String, "a"), of(AtomicType::AnyUri, "a")),
        (of(AtomicType::String, "a"), of(AtomicType::UntypedAtomic, "a")),
        (qname("urn:a", "p:x"), qname("urn:a", "q:x")),
        (qname("urn:a", "x"), qname("urn:b", "x")),
        (of(AtomicType::HexBinary, "0f"), of(AtomicType::HexBinary, "0F")),
    ];
    for (a, b) in pairs {
        let same = equality_key(&a).is_some() && equality_key(&a) == equality_key(&b);
        assert_eq!(same, equal(&a, &b), "{a:?} and {b:?}");
    }
    assert_eq!(equality_key(&of(AtomicType::Integer, "one")), None);
}
