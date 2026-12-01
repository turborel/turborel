//! An XML probe written and read back as it was, and malformed bytes
//! refused (RULES.md D1575).

use super::*;

/// A name of `local`, of a namespace and prefix if `spaced`.
fn named(local: &str, spaced: bool) -> Option<QName> {
    let (prefix, uri) = if spaced { (Some("p".into()), Some("urn:n".into())) } else { (None, None) };
    Some(QName { prefix, uri, local: local.into() })
}

/// A probe of every kind of its parts: both axes and targets, a name of a
/// namespace and any name, each kind of literal and an operator, a row
/// asked, a filter and a relation.
fn probe() -> XmlProbe {
    let pattern = PathPattern {
        steps: vec![Step { axis: Axis::Child, name: named("BOOK", true) }, Step { axis: Axis::Descendant, name: None }],
        target: Target::Attribute,
    };
    let comparisons = vec![
        Comparison { op: crate::value::CompOp::Ge, literal: Literal::Number(2.5) },
        Comparison { op: crate::value::CompOp::Ne, literal: Literal::String("a".into()) },
        Comparison { op: crate::value::CompOp::Eq, literal: Literal::Untyped(String::new()) },
    ];
    let lookup = XmlLookup { pattern: pattern.clone(), comparisons: comparisons.clone(), row: Some(u64::MAX) };
    let plain = XmlLookup {
        pattern: PathPattern { steps: vec![Step { axis: Axis::Child, name: named("A", false) }], target: Target::Element },
        comparisons: Vec::new(),
        row: None,
    };
    let filter = XmlFilter { at: 1, pattern, comparisons };
    let related = XmlRelated { relation: Relation::PrecedingSibling, name: named("S", false) };
    XmlProbe {
        queries: vec![XmlQuery { lookup: lookup.clone(), filters: vec![filter], related: Some(related) }, XmlQuery::of(plain.clone())],
        answered: false,
        lookups: vec![lookup, plain],
        any: true,
    }
}

/// `probe` written.
fn written(probe: &XmlProbe) -> Vec<u8> {
    let mut out = Vec::new();
    put_xml(&mut out, probe).expect("written");
    out
}

/// Verifies: [DESIGN] RULES.md D1575, D1507. A probe holding every kind of
/// part is read back as it was, each relation too, and a probe of no
/// query or lookup.
#[test]
fn an_xml_probe_is_read_back_as_it_was() {
    let probe = probe();
    let bytes = written(&probe);
    let mut r = Reader::new(&bytes, "a part");
    assert_eq!(format!("{:?}", xml(&mut r).unwrap()), format!("{probe:?}"));
    assert!(r.at_end());
    for relation in RELATIONS {
        let mut one = probe.clone();
        if let Some(q) = one.queries.first_mut() {
            q.related = Some(XmlRelated { relation, name: None });
        }
        let bytes = written(&one);
        assert_eq!(format!("{:?}", xml(&mut Reader::new(&bytes, "a part")).unwrap()), format!("{one:?}"));
    }
    let empty = XmlProbe { queries: Vec::new(), answered: true, lookups: Vec::new(), any: false };
    let bytes = written(&empty);
    assert_eq!(format!("{:?}", xml(&mut Reader::new(&bytes, "a part")).unwrap()), format!("{empty:?}"));
}

/// Verifies: [DESIGN] RULES.md D1575. Bytes cut short at every length, a
/// flag of 2, a pattern of no step, more lookups than a probe reads and
/// unknown tags are refused as malformed, and a probe past its bounds is
/// not written, so its part stays home.
#[test]
fn malformed_xml_probe_bytes_are_refused() {
    let bytes = written(&probe());
    for end in 0..bytes.len() {
        assert!(xml(&mut Reader::new(bytes.get(..end).unwrap(), "a part")).is_err(), "cut at {end}");
    }
    let refused = |bytes: &[u8]| xml(&mut Reader::new(bytes, "a part")).unwrap_err().code;
    let code = crate::error::Code::Corrupt;
    assert_eq!(refused(&[2, 0, 0, 0, 0, 0]), code, "a flag of 2");
    let lookups = u32::try_from(MAX_LOOKUPS + 1).unwrap().to_le_bytes();
    assert_eq!(refused(&[[0, 0, 0, 0, 0, 0].as_slice(), &lookups].concat()), code, "too many lookups");
    let no_step = [0_u8, 0, 0, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0];
    assert_eq!(refused(&no_step), code, "no step");
    let target = [0_u8, 0, 0, 0, 0, 0, 1, 0, 0, 0, 9];
    assert_eq!(refused(&target), code, "no target 9");
    let mut past = probe();
    past.lookups = vec![past.lookups[1].clone(); MAX_LOOKUPS + 1];
    assert!(put_xml(&mut Vec::new(), &past).is_none());
}
