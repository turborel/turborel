//! Unit tests of which programs tell the characters past ASCII apart
//! (RULES.md D1345), and of what the matchers find of such characters
//! against the matcher of threads.

use crate::regex::bounded::{self, Scratch};
use crate::regex::dfa::{Dfa, Scan, fits};
use crate::regex::{Regex, Utf8, pike};

/// Patterns and flags. Those before `BLIND` tell no character past ASCII
/// from another, and the rest do.
const PATTERNS: [(&str, &str); 14] = [
    ("[^/]+", ""),
    ("^https?://(www\\.)?([^/]+)/.*$", "s"),
    (".+", "s"),
    ("(.*)/(.*)", "s"),
    ("[a-z]+", ""),
    ("[^ ]+x", ""),
    ("x[^/]?y", ""),
    ("[é]+", ""),
    ("[^é]+", ""),
    (".", ""),
    ("é|ü", ""),
    ("\\p{L}+", ""),
    ("k", "i"),
    ("(.)\\1", ""),
];

/// How many of `PATTERNS` come first and tell none of them apart.
const BLIND: usize = 7;

/// Texts with characters past ASCII of two, three and four octets, the
/// newlines past ASCII among them.
const TEXTS: [&str; 11] = [
    "é",
    "aé/b",
    "éü",
    "üé",
    "https://пример.рф/путь",
    "http://www.example.test/é",
    "x\u{85}y",
    "a\u{2028}b",
    "日本/語x",
    "/",
    "\u{1F600}/\u{212A}",
];

/// Verifies: [DESIGN] RULES.md D1345 a program tells no character past
/// ASCII from another where each instruction that matches a character
/// matches all of them or none, as `[^/]`, the wildcard of the flag `s` and
/// characters of ASCII do. A class or a character past ASCII, a
/// category, the wildcard without the flag, which leaves out the
/// newlines past ASCII, a letter whose case has one past ASCII under the
/// flag `i` (K and the Kelvin sign), and a back-reference tell them
/// apart. Of a pattern of a URL's host the class of the host and the
/// wildcard hold every one, each character of ASCII none.
#[test]
fn which_programs_tell_the_characters_past_ascii_apart() {
    for (n, (pattern, flag)) in PATTERNS.iter().enumerate() {
        let regex = Regex::new(pattern, flag).unwrap();
        assert_eq!(regex.program.passed.past.is_some(), n < BLIND, "{pattern:?} {flag:?}");
    }
    let regex = Regex::new("^https?://(www\\.)?([^/]+)/.*$", "s").unwrap();
    let past = regex.program.passed.past.clone().unwrap();
    for (inst, every) in regex.program.insts.iter().zip(&past) {
        let holds_one = super::super::runs::taken_by(inst).is_some_and(|set| set.ranges().iter().any(|&(_, last)| last >= 0x80));
        let wildcard = matches!(inst, super::Inst::AnyButCrlf);
        assert_eq!(*every, holds_one || wildcard, "{inst:?}");
    }
}

/// Verifies: [DESIGN] RULES.md D1345 [F&O 3.1 §5.6] over each pattern
/// with no back-reference and each text read where it lies, from each
/// position a character begins at, the matcher that marks, alone and in
/// a searcher, finds the match and the groups the matcher of threads
/// finds, and none where it finds none; one automaton kept across all
/// the texts ends where that match ends; and asked only whether there is
/// a match, the searcher says what the matcher of threads does.
#[test]
fn the_matchers_find_what_the_matcher_of_threads_does_past_ascii() {
    for (pattern, flag) in PATTERNS {
        let regex = Regex::new(pattern, flag).unwrap();
        if regex.back_references {
            continue;
        }
        let (mut searcher, mut automaton) = (regex.searcher(), Dfa::default());
        for text in TEXTS {
            let utf8 = Utf8::of(text);
            for (from, _) in text.char_indices().chain([(text.len(), ' ')]) {
                let theirs = pike::search(&regex.program, &utf8, from, true).unwrap();
                if let Some(positions) = bounded::positions(&regex.program, text.len(), from) {
                    let mut kept = Scratch::default();
                    let marked = bounded::search(&regex.program, &utf8, (from, positions), true, &mut kept).unwrap();
                    let slots = marked.then(|| kept.slots().to_vec());
                    assert_eq!(slots, theirs, "{pattern:?} {text:?} {from}, the matcher that marks alone");
                }
                let found = searcher.find_in(&utf8, from).unwrap();
                let wanted = theirs.as_ref().map(|slots| slots.chunks(2).map(|p| p[0].zip(p[1])).collect::<Vec<_>>());
                assert_eq!(found.map(|f| f.spans), wanted, "{pattern:?} {text:?} {from}");
                if fits(&regex.program) {
                    let end = theirs.as_ref().map(|slots| slots[1].unwrap()).map_or(Scan::None, Scan::Ends);
                    assert_eq!(automaton.scan(&regex.program, &utf8, from, false).unwrap(), end, "{pattern:?} {text:?} {from}");
                }
            }
            assert_eq!(searcher.is_match(text).unwrap(), pike::search(&regex.program, &utf8, 0, false).unwrap().is_some());
        }
    }
}
