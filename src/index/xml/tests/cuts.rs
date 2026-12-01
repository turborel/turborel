//! An XML index's searches cut into parts by row (RULES.md D1575), of each
//! method, against its search alone and against a copy filled in another
//! order, whose dictionary numbers its paths otherwise, cut where the
//! first was.

use super::*;
use crate::index::cut_check::{alike, covering};
use crate::index::xml::XmlProbe;

/// The document of row `n`, of an element named by its row among three,
/// so the order rows come in orders the paths' ids.
fn order(n: u64) -> String {
    let gift = if n.is_multiple_of(7) { "<gift/>" } else { "" };
    format!(r#"<order id="{n}"><item{} price="{}">{gift}<name>n{}</name></item{}></order>"#, n % 3, n % 50, n % 4, n % 3)
}

/// Two indexes of `method` holding the documents of rows 0 to 1,199, the
/// second written in the reverse order with documents of other paths
/// written and taken back between.
fn copies(method: Method) -> (Arc<dyn Index>, Arc<dyn Index>) {
    let (first, second) = (index(method), index(method));
    for n in 0..1_200 {
        first.insert(key(&order(n)), n).unwrap();
    }
    for n in (0..1_200).rev() {
        second.insert(key(&order(n)), n).unwrap();
        if n % 11 == 0 {
            let other = key(&format!("<other{n}><name>x</name></other{n}>"));
            second.insert(other.clone(), n.saturating_add(90_000)).unwrap();
            second.remove(&other, n.saturating_add(90_000)).unwrap();
        }
    }
    let (first, second): (Arc<dyn Index>, Arc<dyn Index>) = (first, second);
    (first, second)
}

/// A probe of `lookups`, of every one or of any.
fn probe(lookups: Vec<XmlLookup>, any: bool) -> Probe {
    Probe::Xml(Box::new(XmlProbe { queries: Vec::new(), answered: false, lookups, any }))
}

/// Every entry, a probe of one lookup, of two each and of two any.
fn probes() -> Vec<Probe> {
    use Axis::{Child, Descendant};
    let lookup = |pattern, comparisons| XmlLookup { pattern, comparisons, row: None };
    let price = lookup(path(&[(Descendant, "*"), (Child, "price")], Target::Attribute), vec![compared(CompOp::Gt, Literal::Number(40.0))]);
    let gift = lookup(path(&[(Descendant, "gift")], Target::Element), Vec::new());
    let names = lookup(path(&[(Descendant, "name")], Target::Element), vec![compared(CompOp::Eq, Literal::String("n1".into()))]);
    vec![Probe::All, probe(vec![price.clone()], false), probe(vec![gift.clone(), names.clone()], false), probe(vec![gift, price], true)]
}

/// Verifies: [EXTENSION] RULES.md D1575, D1508. Of each method, every
/// entry and probes of one lookup, of each of two and of any of two, cut
/// into up to 1, 4 and 16 parts, give their search's rows each once, and a
/// copy filled in the reverse order, its paths numbered otherwise, cut
/// where the first was gives the same rows part by part. A read of every
/// entry and a probe are cut into several parts. Of `xml_value`, a probe
/// of a lookup compared with no value, which reads every entry, is not
/// cut, and one of values is.
#[test]
fn an_xml_search_is_cut_by_row_into_the_same_parts_on_either_copy() {
    for method in [Method::Path, Method::Value, Method::Property, Method::Primary] {
        let (first, second) = copies(method);
        for probe in probes() {
            let Probe::Xml(asked) = &probe else { continue };
            let whole = method == Method::Value && asked.lookups.iter().any(|l| l.comparisons.is_empty());
            assert_eq!(first.cuts(&probe, 4).is_none(), whole, "{method:?}: a lookup reading every entry is not cut");
        }
        for probe in probes().into_iter().filter(|p| first.cuts(p, 4).is_some()) {
            for most in [1, 4, 16] {
                alike(&first, &second, &probe, most);
            }
        }
        let probes = probes();
        assert!(alike(&first, &second, &probes[0], 16) > 4, "{method:?}: every entry in many parts");
        assert!(alike(&first, &second, &probes[1], 16) > 4, "{method:?}: a probe in many parts");
    }
}

/// Verifies: [EXTENSION] RULES.md D1575. An empty index is one empty part;
/// a probe the index answers alone and a comparison are not cut; cuts not
/// ascending and cuts not a row's octets are refused.
#[test]
fn an_xml_index_cuts_its_boundaries() {
    let empty: Arc<dyn Index> = index(Method::Path);
    let (cuts, parts) = covering(&empty, &Probe::All, 4);
    assert!(cuts.is_empty() && parts == vec![Vec::new()]);
    let answered = Probe::Xml(Box::new(XmlProbe { queries: Vec::new(), answered: true, lookups: Vec::new(), any: false }));
    assert!(empty.cuts(&answered, 4).is_none() && Arc::clone(&empty).ranges_at(&answered, &[]).is_none());
    assert!(empty.cuts(&Probe::Compare { op: CompOp::Eq, value: Value::Null }, 4).is_none());
    let row = |r: u64| r.to_be_bytes().to_vec();
    assert!(Arc::clone(&empty).ranges_at(&Probe::All, &[row(5), row(2)]).is_none());
    assert!(Arc::clone(&empty).ranges_at(&Probe::All, &[vec![1, 2]]).is_none());
}

/// Verifies: [EXTENSION] RULES.md D1570, D1575. A populated index of each
/// XML method cuts a probe of each kind exactly when its method says
/// before the read that it does. Every entry and a probe of lookups it
/// does not answer alone are cut, but of `xml_value` a probe of a lookup
/// compared with no value.
#[test]
fn an_xml_index_cuts_each_kind_of_probe_as_its_method_says() {
    for method in [Method::Path, Method::Value, Method::Property, Method::Primary] {
        let (index, _) = copies(method);
        let mut probes = crate::index::cut_check::every_kind(&Value::Char("n1".into()), vec![crate::index::cut_check::any_call()]);
        probes.extend(self::probes());
        let cut = crate::index::cut_check::agrees(&index, method.name(), &probes);
        assert_eq!(cut, if method == Method::Value { 4 } else { 6 }, "{method:?}");
    }
}

/// Verifies: [EXTENSION] RULES.md R-TEST-8, D1570, D1575. MC/DC of
/// `cut_probe`, a probe of a kind cut and not `xml_value`'s reading every
/// entry, `method == Value && a lookup compared with no value`. A lookup
/// of no value is not cut of `xml_value`, and is of `xml_path`, the method
/// deciding. A lookup of a value is cut of `xml_value`, the comparisons
/// deciding. A probe the index answers alone is not cut, its kind
/// deciding.
#[test]
fn an_xml_probe_is_cut_by_each_condition() {
    use Axis::Descendant;
    let lookup = |comparisons| XmlLookup { pattern: path(&[(Descendant, "gift")], Target::Element), comparisons, row: None };
    let bare = probe(vec![lookup(Vec::new())], false);
    let valued = probe(vec![lookup(vec![compared(CompOp::Eq, Literal::String("x".into()))])], false);
    let answered = Probe::Xml(Box::new(XmlProbe { queries: Vec::new(), answered: true, lookups: Vec::new(), any: false }));
    assert!(!crate::index::xml::cut_probe(Method::Value, &bare), "reads every entry");
    assert!(crate::index::xml::cut_probe(Method::Path, &bare), "the method decides");
    assert!(crate::index::xml::cut_probe(Method::Value, &valued), "the comparisons decide");
    assert!(!crate::index::xml::cut_probe(Method::Path, &answered), "the kind decides");
}
