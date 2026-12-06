//! Unit tests of which patterns are matched as steps (RULES.md D1444),
//! and of what the steps find against the matcher of threads.

use crate::regex::{Regex, Utf8, pike};

/// Patterns and flags. Those before `STEPPED` are matched as steps, and
/// the rest are not.
const PATTERNS: [(&str, &str); 22] = [
    ("^https?://(www\\.)?([^/]+)/.*$", "s"),
    ("^https?://(www\\.)?([^/]+)/", ""),
    ("^(a)?(ab)?([^b]+)b", ""),
    ("^x[^/]*$", ""),
    ("^é(ü)?[^/]+/", ""),
    ("^a b c", "x"),
    ("https?://([^/]+)/", ""),
    ("^[^/]+[^/]+/", ""),
    ("^[^/]+x", ""),
    ("^[^/]+?/", ""),
    ("^a(b|c)", ""),
    ("^.*$", ""),
    ("^a[^/]{2}/", ""),
    ("^(a)\\1", ""),
    ("^abc", "i"),
    ("^ab$", "m"),
    ("^[a-z]+/", ""),
    ("^[^abcd]+/", ""),
    ("^([^ ,;]*) (.*)", "s"),
    ("^(www\\.)?(w)?([^/.]+)\\.", ""),
    ("^\\s", ""),
    ("^(a)?(b)?(c)?x", ""),
];

/// How many of `PATTERNS` come first and are matched as steps.
const STEPPED: usize = 6;

/// Texts of ASCII and not. They hold links with a host and without, `www.`
/// as a host or before one, and characters past ASCII in hosts and paths.
const TEXTS: [&str; 18] = [
    "https://www.example.test/a/b",
    "http://example.test/",
    "http://www./x",
    "http://www/x",
    "https://www.www.test/",
    "http://пример.рф/путь",
    "http://example.test",
    "ftp://example.test/",
    "",
    "abab",
    "aabb",
    "ab",
    "xyz",
    "x/",
    "éü日本/x",
    "é日/",
    "www.w.test.",
    "word, more\nlines",
];

/// Verifies: [DESIGN] RULES.md D1444 a pattern is matched as steps where
/// it is anchored at the string's start and made of literals, optional
/// literals, greedy loops of a class of all but one octet of ASCII whose
/// longest way is their only one, and the rest under the flag `s`
/// (RULES.md D3938). So are the patterns of a link's host, of optional
/// groups that overlap a loop, of a loop to the string's end, of
/// characters past ASCII, and of literals under the flag `x`. Of each condition broken one pattern is
/// not, for no anchor, two
/// loops one after another, a loop before a literal it does not stop at,
/// a loop not greedy, a choice, the wildcard without the flag `s`, a
/// counted loop, a back-reference, the flags `i` and `m`, a class that
/// leaves out the characters past ASCII, ones that leave out four, three
/// and two octets, a class alone, and more optional groups than are tried.
#[test]
fn which_patterns_are_matched_as_steps() {
    for (n, (pattern, flag)) in PATTERNS.iter().enumerate() {
        let regex = Regex::new(pattern, flag).unwrap();
        assert_eq!(regex.program.passed.onepass.is_some(), n < STEPPED, "{pattern:?} {flag:?}");
    }
}

/// Verifies: [DESIGN] RULES.md D1444 [F&O 3.1 §5.6] of each pattern
/// matched as steps, over each text read where it lies, from its start
/// and past it, the steps find the match and the groups the matcher of
/// threads finds, an optional group taken where it is and the rest then
/// match, else unset, and none where it finds none.
#[test]
fn the_steps_find_what_the_matcher_of_threads_does() {
    for (pattern, flag) in PATTERNS.iter().take(STEPPED) {
        let regex = Regex::new(pattern, flag).unwrap();
        let onepass = regex.program.passed.onepass.as_ref().unwrap();
        for text in TEXTS {
            for from in [0, 1] {
                let threads = pike::search(&regex.program, &Utf8::of(text), from, true).unwrap();
                let mut slots = vec![Some(7); regex.program.slots];
                let found = onepass.search(text.as_bytes(), from, &mut slots);
                assert_eq!(found.then_some(slots), threads, "{pattern:?} {text:?} from {from}");
            }
        }
    }
}
