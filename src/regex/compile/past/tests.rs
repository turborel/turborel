//! Unit tests of the classes a program reads the characters past ASCII
//! in (RULES.md D1345, D3650), and of what the matchers find of such
//! characters against the matcher of threads.

use crate::regex::bounded::{self, Scratch};
use crate::regex::dfa::{Dfa, Scan, fits};
use crate::regex::{Regex, Utf8, pike};

/// Patterns and flags, and how many classes each reads the characters
/// past ASCII in, none if it reads each alone.
const PATTERNS: [(&str, &str, Option<usize>); 18] = [
    ("[^/]+", "", Some(1)),
    ("^https?://(www\\.)?([^/]+)/.*$", "s", Some(1)),
    (".+", "s", Some(1)),
    ("(.*)/(.*)", "s", Some(1)),
    ("[a-z]+", "", Some(1)),
    ("[^ ]+x", "", Some(1)),
    ("x[^/]?y", "", Some(1)),
    ("[é]+", "", Some(2)),
    ("[^é]+", "", Some(2)),
    (".", "", Some(2)),
    ("^https?://(www\\.)?([^/]+)/.*$", "", Some(2)),
    ("é|ü", "", Some(3)),
    ("[α-ω]+.|[^\u{85}]x", "", Some(4)),
    ("k", "i", Some(2)),
    ("é|ü|ö|ä|ß|ç|ñ|ø", "", None),
    ("\\p{L}+", "", None),
    ("(.)\\1", "", None),
    ("[\u{10000}-\u{10FFFF}]", "", Some(2)),
];

/// Texts with characters past ASCII of two, three and four octets, the
/// newlines past ASCII among them.
const TEXTS: [&str; 13] = [
    "é",
    "aé/b",
    "éü",
    "üé",
    "https://пример.рф/путь",
    "http://www.example.test/é",
    "http://пример.рф/a\u{2028}b",
    "x\u{85}y",
    "a\u{2028}b",
    "日本/語x",
    "/",
    "\u{1F600}/\u{212A}",
    "αβγ\u{85}x",
];

/// Verifies: [DESIGN] RULES.md D1345, D3650 a program reads the
/// characters past ASCII in the classes its instructions hold alike. One
/// class where each instruction that matches a character holds all of
/// them or none, as `[^/]`, the wildcard of the flag `s` and characters
/// of ASCII do. Two where the wildcard without the flag leaves out the
/// newlines past ASCII, or a class holds one character past ASCII, or a
/// letter has a case past ASCII under the flag `i` (K and the Kelvin
/// sign); three of two characters past ASCII. None where the classes
/// would pass eight, the bounds of a category of letters pass their
/// most, or a back-reference may match any character. Of a pattern of a
/// URL's host each instruction holds a class as its set holds the
/// characters of it, and each newline past ASCII is of one class apart
/// from every other character past ASCII.
#[test]
fn the_classes_a_program_reads_the_characters_past_ascii_in() {
    for (pattern, flag, count) in PATTERNS {
        let regex = Regex::new(pattern, flag).unwrap();
        assert_eq!(regex.program.passed.past.as_ref().map(super::Past::count), count, "{pattern:?} {flag:?}");
    }
    let regex = Regex::new("^https?://(www\\.)?([^/]+)/.*$", "").unwrap();
    let past = regex.program.passed.past.clone().unwrap();
    let newline = past.class(0x85);
    assert!([0x2028, 0x2029].iter().all(|&c| past.class(c) == newline));
    assert!([0x80, 0x84, 0x86, 0xE9, 0x2027, 0x202A, 0x1F600].iter().all(|&c| past.class(c) != newline));
    for (pc, inst) in regex.program.insts.iter().enumerate() {
        for c in ['é', '\u{85}', '\u{2028}', '\u{1F600}'] {
            let set = super::super::runs::taken_by(inst);
            let wanted = set.is_some_and(|set| set.contains(c));
            assert_eq!(past.holds(pc, past.class(u32::from(c))), wanted, "{inst:?} {c:?}");
        }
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
    for (pattern, flag, _) in PATTERNS {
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

/// A pattern of a loop of a set of `ranges` ranges past ASCII, apart from
/// each other, so each cuts the code points twice.
fn of_ranges(ranges: u32) -> String {
    let set: String = (0..ranges)
        .map(|i| {
            let first = char::from_u32(0x400_u32.saturating_add(i.saturating_mul(8))).unwrap();
            let last = char::from_u32(0x403_u32.saturating_add(i.saturating_mul(8))).unwrap();
            format!("{first}-{last}")
        })
        .collect();
    format!("x[{set}]+y")
}

/// Verifies: [DESIGN] RULES.md D3938 a program of `MOST_CUTS` cuts past
/// ASCII reads in classes, and one of more reads each character alone.
#[test]
fn classes_are_found_up_to_the_most_cuts() {
    let most = u32::try_from(super::MOST_CUTS).unwrap().checked_div(2).unwrap();
    let at = Regex::new(&of_ranges(most), "").unwrap();
    assert_eq!(at.program.passed.past.as_ref().map(super::Past::count), Some(2));
    let past = Regex::new(&of_ranges(most.saturating_add(1)), "").unwrap();
    assert!(past.program.passed.past.is_none());
}
