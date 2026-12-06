//! Unit tests of which patterns are matched as steps (RULES.md D1444),
//! and of what the steps find against the matcher of threads.

use crate::regex::{Regex, Utf8, pike};

/// Patterns and flags. Those before `STEPPED` are matched as steps, and
/// the rest are not.
const PATTERNS: [(&str, &str); 31] = [
    ("^https?://(www\\.)?([^/]+)/.*$", "s"),
    ("^https?://(www\\.)?([^/]+)/", ""),
    ("^(a)?(ab)?([^b]+)b", ""),
    ("^x[^/]*$", ""),
    ("^é(ü)?[^/]+/", ""),
    ("^a b c", "x"),
    ("^https?://(www\\.)?([^/]+)/.*$", ""),
    ("^.*$", ""),
    ("^a(.+)$", ""),
    ("^(x)?[a-z]*$", ""),
    ("^[^\u{e9}]+$", ""),
    ("^(w)?[^/]*/.+$", "s"),
    ("^[^/]*/[a-z]*$", ""),
    ("https?://([^/]+)/", ""),
    ("^[^/]+[^/]+/", ""),
    ("^[^/]+x", ""),
    ("^[^/]+?/", ""),
    ("^a(b|c)", ""),
    ("^.*", ""),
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
    ("^[^/]*.+$", ""),
    ("^.*?$", ""),
];

/// How many of `PATTERNS` come first and are matched as steps.
const STEPPED: usize = 13;

/// Texts of ASCII and not. They hold links with a host and without, `www.`
/// as a host or before one, characters past ASCII in hosts and paths, and
/// each newline of UTS #18 RL1.6 in a path, before its end and at it,
/// within a word of eight octets and past one.
const TEXTS: [&str; 27] = [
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
    "http://example.test/a/long/path/and/more\nof/it",
    "http://example.test/x\r",
    "http://example.test/x\u{85}y",
    "http://www.example.test/x\u{2028}",
    "http://example.test/\u{2029}",
    "http://example.test/\u{b}\u{c}",
    "http://example.test/caf\u{e9}/\u{e9}t\u{e9}/and/a/long/tail",
    "abcdefghijklmnopqrstuvwxyz",
    "a\u{e9}",
];

/// Verifies: [DESIGN] RULES.md D1444, D4030 a pattern is matched as steps
/// where it is anchored at the string's start and made of literals,
/// optional literals, greedy loops of a class of all but one octet of
/// ASCII whose longest way is their only one (RULES.md D3938), the rest
/// under the flag `s`, and a greedy loop of any class before the string's
/// `$`. So are the patterns of a link's host, of optional groups that
/// overlap a loop, of a loop to the string's end, of characters past
/// ASCII, of literals under the flag `x`, of the wildcard's loop without
/// `s` before `$`, of at least one, of a class of many octets and of one
/// past ASCII before `$`, and of a loop before a rest that may take
/// nothing. Of each condition broken one pattern is not, for no anchor,
/// two loops one after another, a loop before a literal it does not stop
/// at, a loop not greedy, a choice, the wildcard's loop without `s` and no
/// `$`, a counted loop, a back-reference, the flags `i` and `m`, a class
/// that leaves out the characters past ASCII, or four, three or two
/// octets, before a literal, a class alone, more optional groups than are
/// tried, a loop before a rest that must take a character, and a rest not
/// greedy.
#[test]
fn which_patterns_are_matched_as_steps() {
    for (n, (pattern, flag)) in PATTERNS.iter().enumerate() {
        let regex = Regex::new(pattern, flag).unwrap();
        assert_eq!(regex.program.passed.onepass.is_some(), n < STEPPED, "{pattern:?} {flag:?}");
    }
}

/// Verifies: [DESIGN] RULES.md D1444, D4030 [F&O 3.1 §5.6] of each
/// pattern matched as steps, over each text read where it lies, from its
/// start and past it, the steps find the match and the groups the matcher
/// of threads finds, an optional group taken where it is and the rest
/// then match, else unset, and none where it finds none, as where a
/// newline lies in the rest of a loop that stops at it.
#[test]
fn the_steps_find_what_the_matcher_of_threads_does() {
    for (pattern, flag) in PATTERNS.iter().take(STEPPED) {
        let regex = Regex::new(pattern, flag).unwrap();
        let onepass = regex.program.passed.onepass.as_ref().unwrap();
        for text in TEXTS {
            for from in [0, 1] {
                let threads = pike::search(&regex.program, &Utf8::of(text), from, true).unwrap();
                let mut slots = vec![Some(7); regex.program.slots];
                let found = onepass.search((&Utf8::of(text), text.as_bytes()), from, &mut slots).unwrap();
                assert_eq!(found.then_some(slots), threads, "{pattern:?} {text:?} from {from}");
            }
        }
    }
}

/// What the made patterns are put together of after their `^`: literals,
/// optional groups, loops of classes of one octet left out and of many,
/// of characters past ASCII, the wildcard's loops, and groups of them.
const PIECES: [&str; 18] = [
    "a",
    "w",
    "/",
    "\\.",
    "(www\\.)?",
    "(a)?",
    "(/)?",
    "[^/]+",
    "[^/]*",
    "([^/]+)",
    "[a-z]*",
    "[^\\n]*",
    ".*",
    ".+",
    "(.*)",
    "[^é]*",
    "[^a]+",
    "x",
];

/// How the made patterns end: at the string's end alone or after a loop
/// of the wildcard, of a class, or of one past ASCII, or with no anchor.
const ENDS: [&str; 7] = ["$", "", ".*$", "(.+)$", "[a-z]*$", "[^é]+$", "/.*$"];

/// The characters of the made texts: letters of the pieces, a link's
/// marks, a CR and an LF, and characters past ASCII of two and three
/// octets, two of them newlines.
const LETTERS: [char; 12] = ['a', 'w', 'x', 'z', '/', '.', '\n', '\r', 'é', '\u{85}', '\u{2028}', '日'];

/// The next number of a fixed sequence (xorshift), so what is made is the
/// same every run.
fn next(state: &mut u64) -> usize {
    *state ^= *state << 13_u32;
    *state ^= *state >> 7_u32;
    *state ^= *state << 17_u32;
    usize::try_from(*state >> 33_u32).unwrap()
}

/// An anchored pattern of one to four pieces and an end.
fn made_pattern(state: &mut u64) -> String {
    let mut made = String::from("^");
    for _ in 0..=next(state) % 4 {
        made.push_str(PIECES[next(state).checked_rem(PIECES.len()).unwrap()]);
    }
    made.push_str(ENDS[next(state).checked_rem(ENDS.len()).unwrap()]);
    made
}

/// A text of up to 40 characters, a link's start before it at times, so
/// a scan of its rest crosses words of eight octets.
fn made_text(state: &mut u64) -> String {
    let mut made = String::from(if next(state).is_multiple_of(2) { "http://www." } else { "" });
    for _ in 0..next(state) % 41 {
        made.push(LETTERS[next(state).checked_rem(LETTERS.len()).unwrap()]);
    }
    made
}

/// Verifies: [DESIGN] RULES.md D1444, D4030 [F&O 3.1 §5.6] of patterns
/// made at random of literals, optional groups, loops of classes and of
/// the wildcard, under the flag `s` and without, and read as XQuery 1.0
/// reads them, those matched as steps find the match and every group the
/// matcher of threads finds, over texts made at random of letters, a
/// link's marks, each kind of newline and characters past ASCII, read
/// where they lie and by their octets alone. Enough are matched as steps,
/// and enough of them end in a loop that stops, that both ways are held.
#[test]
fn made_patterns_matched_as_steps_find_what_the_matcher_of_threads_does() {
    let mut state = 0x2545_F491_4F6C_DD1D_u64;
    let (mut stepped, mut stopping, mut found) = (0_usize, 0_usize, 0_usize);
    for n in 0..3000_usize {
        let pattern = made_pattern(&mut state);
        let flag = if n.is_multiple_of(2) { "" } else { "s" };
        let regex = if n % 3 == 2 { Regex::xquery(&pattern, flag) } else { Regex::new(&pattern, flag) }.unwrap();
        let Some(onepass) = regex.program.passed.onepass.as_ref() else { continue };
        stepped = stepped.saturating_add(1);
        stopping =
            stopping.saturating_add(usize::from(onepass.steps.iter().any(|step| matches!(step, super::Step::Rest { stops: Some(_), .. }))));
        for _ in 0..40_usize {
            let text = made_text(&mut state);
            let threads = pike::search(&regex.program, &Utf8::of(&text), 0, true).unwrap();
            let mut slots = vec![Some(7); regex.program.slots];
            let steps = onepass.search((&Utf8::of(&text), text.as_bytes()), 0, &mut slots).unwrap();
            assert_eq!(steps.then_some(slots), threads, "{pattern:?} {flag:?} in {text:?}");
            found = found.saturating_add(usize::from(steps));
        }
    }
    assert!(stepped >= 600 && stopping >= 300 && found >= 3000, "stepped {stepped}, stopping {stopping}, found {found}");
}

/// Verifies: [DESIGN] RULES.md D4033 a literal of one to twelve octets is
/// found where its octets lie, with a word of the text past it and short
/// of one, and not where any one of its octets differs, nor where the text
/// ends within it. The walk goes back to an optional group taken where a
/// later step fails, passes over it with its group unset, and goes back
/// past the last group taken to the one before.
#[test]
fn literals_and_optional_groups_are_walked_as_the_matcher_of_threads_takes_them() {
    let alphabet = b"abcdefghijkl";
    for len in 1..=alphabet.len() {
        let octets: Vec<u8> = alphabet.iter().copied().take(len).collect();
        let literal = super::Literal::of(octets.clone());
        for pad in [0_usize, 3, 8] {
            let mut text = octets.clone();
            text.extend(std::iter::repeat_n(b'z', pad));
            assert_eq!(super::taken(&literal, &text, 0), Some(len), "{len} octets, {pad} past");
            for wrong in 0..len {
                let changed: Vec<u8> = text.iter().enumerate().map(|(n, &octet)| if n == wrong { b'Z' } else { octet }).collect();
                assert_eq!(super::taken(&literal, &changed, 0), None, "{len} octets, {pad} past, {wrong} changed");
            }
            let short: Vec<u8> = octets.iter().copied().take(len.saturating_sub(1)).collect();
            assert_eq!(super::taken(&literal, &short, 0), None, "{len} octets cut short");
        }
    }
    for (pattern, text) in [("^(a)?a$", "a"), ("^(a)?a$", "aa"), ("^(a)?(a)?a$", "a"), ("^(a)?(a)?a$", "aa"), ("^(a)?(b)?ab$", "ab")] {
        let regex = Regex::new(pattern, "").unwrap();
        let onepass = regex.program.passed.onepass.as_ref().unwrap();
        let threads = pike::search(&regex.program, &Utf8::of(text), 0, true).unwrap();
        let mut slots = vec![Some(7); regex.program.slots];
        let found = onepass.search((&Utf8::of(text), text.as_bytes()), 0, &mut slots).unwrap();
        assert!(threads.is_some(), "{pattern:?} {text:?}");
        assert_eq!(found.then_some(slots), threads, "{pattern:?} {text:?}");
    }
}
