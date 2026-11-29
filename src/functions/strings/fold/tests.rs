//! Tests of UPPER and LOWER: the case each character folds to, a call
//! bound to its declared type, and a vector's fold.

use super::*;
use crate::error::SqlState;
use crate::storage::{Coded, Texts};

/// The text of `v`, a character string.
fn shown(v: &Value) -> String {
    let Value::Char(s) = v else { panic!("{v:?}") };
    s.to_string()
}

/// UPPER, or LOWER, bound as the binder binds a call of a string of `t`.
fn bound(upper: bool, t: &DataType) -> ScalarRef {
    Fold::new(upper).typed(std::slice::from_ref(t)).unwrap()
}

/// Verifies: [ISO/IEC 9075-2:2023 §6.33 GR7d] every character that has a
/// case folds to its full case of Unicode 13.0, one character to as many as
/// SpecialCasing gives, `é` to `É`, `ß` to `SS`, the ligature `ﬁ` to `FI`,
/// the title case `ǅ` to `Ǆ` and `ǆ`, `İ` to `i` and a combining dot above;
/// the conditional mappings left out, so a final sigma and a Turkish or
/// Lithuanian `I` fold as any other; a character of no case kept.
#[test]
fn each_character_folds_to_its_full_case() {
    let upper = [("straße", "STRASSE"), ("éclair déjà", "ÉCLAIR DÉJÀ"), ("ﬁne", "FINE"), ("ǅ", "Ǆ"), ("ŉ", "ʼN"), ("ab1€😀", "AB1€😀")];
    for (from, to) in upper {
        assert_eq!(folded_text(from, true).unwrap(), to, "UPPER {from}");
    }
    let lower = [("İZ", "i\u{307}z"), ("ΑΣ", "ασ"), ("ǅ", "ǆ"), ("ÉCLAIR", "éclair"), ("I", "i"), ("\u{212A}", "k"), ("1€", "1€")];
    for (from, to) in lower {
        assert_eq!(folded_text(from, false).unwrap(), to, "LOWER {from}");
    }
}

/// Verifies: [ISO/IEC 9075-2:2023 §6.33 GR7b, GR7d] the function
/// registered folds a string whole, whatever its length comes to, and a
/// null is null.
#[test]
fn the_registered_fold_cuts_nothing() {
    let f = Fold::new(true);
    assert_eq!(shown(&f.call(&[Value::Char("ßß".into())]).unwrap()), "SSSS");
    assert!(f.call(&[Value::Null]).unwrap().is_null());
    assert!(!f.warns());
}

/// Verifies: [DESIGN] RULES.md D1448 a call bound to a declared type is
/// bound to one fold of that type, the same each time, another of another
/// type, and a bound fold binds no further.
#[test]
fn a_type_binds_one_fold() {
    let f = Fold::new(false);
    let (v6, v7) = (DataType::varying(6), DataType::varying(7));
    let one = f.typed(std::slice::from_ref(&v6)).unwrap();
    assert!(Arc::ptr_eq(&one.0, &f.typed(std::slice::from_ref(&v6)).unwrap().0), "the same of the same type");
    assert!(!Arc::ptr_eq(&one.0, &f.typed(std::slice::from_ref(&v7)).unwrap().0), "another of another");
    assert!(one.0.typed(std::slice::from_ref(&v6)).is_none());
    assert!(one.0.warns());
}

/// Verifies: [ISO/IEC 9075-2:2023 §6.33 GR7c, GR7g] a fold bound to its
/// declared type is cut to its length, with the warning 01004 if what is
/// cut is not all spaces, of CHARACTER VARYING and of CHARACTER, without
/// it if it is; a fold no longer than its source is itself, unwarned;
/// `call` gives the value the warned call gives.
#[test]
fn a_fold_longer_than_its_type_is_cut() {
    let cut = Some(SqlState::STRING_TRUNCATED);
    let cases = [
        (true, DataType::varying(6), "straße", "STRASS", cut),
        (true, DataType::varying(7), "straße", "STRASSE", None),
        (true, DataType::character(1), "ß", "S", cut),
        (true, DataType::character(3), "ß  ", "SS ", None),
        (false, DataType::varying(3), "İİ", "i\u{307}i", cut),
        (true, DataType::varying(6), "éa", "ÉA", None),
    ];
    for (upper, t, from, to, warned) in cases {
        let f = bound(upper, &t);
        let (made, warning) = f.0.call_warned(&[Value::Char(from.into())], None).unwrap();
        assert_eq!((shown(&made), warning), (to.to_owned(), warned), "{from} of {t}");
        assert_eq!(shown(&f.0.call(&[Value::Char(from.into())]).unwrap()), to, "{from} called");
    }
}

/// The texts of `of`, none null.
fn texts(of: &[&str]) -> Texts {
    let mut ends = Vec::new();
    let mut text = String::new();
    for s in of {
        text.push_str(s);
        ends.push(text.len());
    }
    Texts::new(text, ends, None)
}

/// The rows of the vector `f` gives of `texts`, if it gives one.
fn batch(f: &dyn ScalarFunction, texts: &Texts) -> Option<Vec<Option<String>>> {
    let column = Column::Texts(texts.clone());
    let Column::Texts(made) = f.eval_batch(&[Arg::Column(&column)], texts.len())?.unwrap() else { panic!("texts") };
    Some((0..made.len()).map(|n| made.get(n).map(str::to_owned)).collect())
}

/// Verifies: [ISO/IEC 9075-2:2023 §6.33 GR7d] RULES.md D363 a vector's
/// fold gives each row its call's value, of ASCII and of strings whose
/// fold is longer, a dictionary's entries too; bound to a declared type,
/// none once a string's length changes, so each row is called and cut.
#[test]
fn a_vector_folds_as_its_rows_do() {
    let rows = ["ab", "straße", "", "é"];
    let expected: Vec<Option<String>> = ["AB", "STRASSE", "", "É"].iter().map(|s| Some((*s).to_owned())).collect();
    assert_eq!(batch(&Fold::new(true), &texts(&rows)), Some(expected));
    let coded = Texts::coded(Coded { codes: vec![1, 0, 1], entries: Arc::new(texts(&["ß", "İ"])) }, None);
    let lowered: Vec<Option<String>> = ["i\u{307}", "ß", "i\u{307}"].iter().map(|s| Some((*s).to_owned())).collect();
    assert_eq!(batch(&Fold::new(false), &coded), Some(lowered));
    let typed = bound(true, &DataType::varying(20));
    assert_eq!(batch(&*typed.0, &texts(&rows)), None, "a length changed");
    assert_eq!(batch(&*typed.0, &texts(&["ab", "é"])), Some(vec![Some("AB".to_owned()), Some("É".to_owned())]));
}
