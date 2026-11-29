//! Tests of the `<similar predicate>`'s matcher: what a pattern is, what
//! it matches, its escape and its padding.

use super::*;

/// Whether `text` is similar to `pattern`, with no escape and no padding.
fn similar(pattern: &str, text: &str) -> bool {
    Similar::new(pattern, None, false).unwrap().is_match(text).unwrap()
}

/// The SQLSTATE `pattern` with `escape` is refused with; empty if taken.
fn state(pattern: &str, escape: Option<&str>) -> String {
    Similar::new(pattern, escape, false).map_or_else(|e| e.sqlstate().as_str().to_owned(), |_| String::new())
}

/// Verifies: [ISO/IEC 9075-2:2023 §8.6 GR7, GR8] each form's language:
/// a choice, the quantifiers and a repeat factor of a least and a most,
/// `%` and `_` of any character a newline among them, a group, and the
/// zero-length pattern of the zero-length string alone; the whole value
/// must be an element of it.
#[test]
fn each_form_has_its_language_8_6() {
    assert!(similar("abc", "abc") && !similar("abc", "abcd") && !similar("abc", "xabc"));
    assert!(similar("a|b", "b") && !similar("a|b", "ab"));
    assert!(similar("ab*", "a") && similar("ab*", "abbb") && !similar("ab+", "a") && similar("ab+", "ab"));
    assert!(similar("ab?c", "ac") && similar("ab?c", "abc") && !similar("ab?c", "abbc"));
    assert!(similar("a{2}", "aa") && !similar("a{2}", "aaa") && similar("a{2,}", "aaaa") && !similar("a{2,}", "a"));
    assert!(similar("a{1,2}", "a") && similar("a{1,2}", "aa") && !similar("a{1,2}", "aaa"));
    assert!(similar("%", "") && similar("a%z", "a\nz") && similar("a_z", "a\nz") && !similar("a_z", "az"));
    assert!(similar("(ab)+", "abab") && !similar("(ab)+", "aba") && similar("x(a|b)y", "xby"));
    assert!(similar("", "") && !similar("", "a"));
    assert!(similar("}.$:", "}.$:"), "SR5 names none of these");
}

/// Verifies: [ISO/IEC 9075-2:2023 §8.6 GR5, GR7j to GR7s] a bracket's
/// characters: an enumeration, a range of code points, none of them after
/// `^`, those before a `^` but those after it, and each set an identifier
/// names, upper or lower case; a reversed range holds none.
#[test]
fn a_bracket_holds_its_characters_8_6() {
    assert!(similar("[abc]", "b") && !similar("[abc]", "d") && similar("[a-c]", "b") && !similar("[a-c]", "d"));
    assert!(similar("[^a-c]", "d") && !similar("[^a-c]", "b") && similar("[a-z^m]", "n") && !similar("[a-z^m]", "m"));
    assert!(similar("[[:ALPHA:]]+", "aZ") && !similar("[[:ALPHA:]]", "1") && similar("[[:alnum:]]+", "a1"));
    assert!(similar("[[:UPPER:]]", "Q") && !similar("[[:UPPER:]]", "q") && similar("[[:LOWER:]]", "q"));
    assert!(similar("[[:DIGIT:]]{3}", "042") && !similar("[[:DIGIT:]]", "x") && !similar("[[:ALPHA:]]", "é"));
    assert!(similar("[[:SPACE:]]", " ") && !similar("[[:SPACE:]]", "\t"));
    assert!(similar("[[:WHITESPACE:]]+", "\t \u{3000}\u{2028}") && !similar("[[:WHITESPACE:]]", "x"));
    assert!(!similar("[c-a]", "b") && similar("[c-ax]", "x"));
}

/// Verifies: [ISO/IEC 9075-2:2023 §8.6 GR2, SR3, SR5, SR7, SR8] what the
/// Format and the Syntax Rules refuse is SQLSTATE 2201B: a character SR5
/// names where no production takes it, an empty term or group, a second
/// quantifier, a bracket open or of nothing, an identifier SR3 does not
/// name, a low value of 0 or a high value below it, an underscore among
/// the digits.
#[test]
fn what_is_no_regular_expression_8_6() {
    let refused = [
        "(",
        ")",
        "a)",
        "a|",
        "|a",
        "()",
        "a**",
        "*",
        "[",
        "[]",
        "[a",
        "[^]",
        "[a-]",
        "[-a]",
        "[[:NONE:]]",
        "[[:ALPHA]]",
        "a{0}",
        "a{0,1}",
        "a{2,1}",
        "a{1_0}",
        "a{",
        "a{1",
        "a{,2}",
        "^",
        "-",
        "]",
        "a{1,2",
        "[%]",
        "[_]",
        "{",
        "[]]",
    ];
    for p in refused {
        assert_eq!(state(p, None), "2201B", "{p}");
    }
    for p in ["a{1,}", "a}", "[a-c^b]"] {
        assert_eq!(state(p, None), "", "{p}");
    }
}

/// Verifies: [ISO/IEC 9075-2:2023 §8.6 SR6, GR3] an escaped character is
/// its second character, a character SR5 names or the escape itself; an
/// escape not one character is 22019, one SR5 names written alone 2200C,
/// another before a character it does not escape 2201B, and `:` beside a
/// character set identifier 2200B.
#[test]
fn the_escape_character_8_6() {
    let escaped = |p: &str, e: &str, t: &str| Similar::new(p, Some(e), false).unwrap().is_match(t).unwrap();
    assert!(escaped("a!%", "!", "a%") && !escaped("a!%", "!", "ab") && escaped("!!", "!", "!"));
    assert!(escaped("[!]!^]+", "!", "]^") && escaped("%%", "%", "%") && escaped("a%_", "%", "a_"));
    assert_eq!(state("a", Some("")), "22019");
    assert_eq!(state("a", Some("!!")), "22019");
    assert_eq!(state("a%b", Some("%")), "2200C");
    assert_eq!(state("%", Some("%")), "2200C");
    assert_eq!(state("a!b", Some("!")), "2201B");
    assert_eq!(state("a!", Some("!")), "2201B");
    assert_eq!(state("[[:DIGIT:]]", Some(":")), "2200B");
    assert_eq!(state("a:%", Some(":")), "");
}

/// Verifies: [ISO/IEC 9075-2:2023 §8.6 GR8, NOTE 345] under a collation
/// of PAD SPACE a value is similar to a pattern whose element it equals
/// with spaces added to either: spaces it ends with, or the pattern's
/// need, or a count of them its loop gives; with no padding neither.
#[test]
fn a_pad_space_collation_adds_spaces_8_6() {
    let padded = |p: &str, t: &str| Similar::new(p, None, true).unwrap().is_match(t).unwrap();
    assert!(padded("ab", "ab  ") && padded("ab   ", "ab") && padded("ab( {3})+", "ab") && padded("", "   "));
    assert!(padded("ab {2}c?", "ab") && !padded("ab", " ab") && !padded("ab", "abc  "));
    assert!(!similar("ab", "ab ") && !similar("ab ", "ab"));
    let chars: Vec<char> = "ab".chars().collect();
    assert!(Similar::new("ab {3}", None, true).unwrap().is_match_in(chars.as_slice()).unwrap());
}
