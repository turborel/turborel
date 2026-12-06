//! Unit tests of the automaton made as texts are read (RULES.md D1188).
//! They test the end it finds against the matcher of threads', which
//! programs have one, and what a searcher that keeps it finds.

use super::super::bounded::tests::{PATTERNS, TEXTS};
use super::super::{Regex, pike};
use super::*;

/// Verifies: [DESIGN] RULES.md D1188 [F&O 3.1 §5.6] over each pattern
/// that has an automaton and each text, from each position, one automaton
/// kept across all the texts, the end it finds is the end of the match
/// the matcher of threads finds, and none where that finds none; asked
/// only whether there is a match, it says so of the same texts; and a
/// searcher that keeps it finds the same match and the same groups as a
/// search of each text alone.
#[test]
fn it_ends_where_the_matcher_of_threads_does() {
    let mut with = 0_usize;
    for (pattern, flag) in PATTERNS {
        let regex = Regex::new(pattern, flag).unwrap();
        let mut searcher = regex.searcher();
        let mut automaton = Dfa::default();
        with += usize::from(fits(&regex.program));
        for text in TEXTS {
            let chars: Vec<char> = text.chars().collect();
            for from in 0..=chars.len() {
                let theirs = pike::search(&regex.program, chars.as_slice(), from, true).unwrap();
                let end = theirs.as_ref().map(|slots| slots[1].unwrap());
                if fits(&regex.program) {
                    let wanted = end.map_or(Scan::None, Scan::Ends);
                    assert_eq!(
                        automaton.scan(&regex.program, chars.as_slice(), from, false).unwrap(),
                        wanted,
                        "{pattern:?} {flag:?} {text:?} {from}"
                    );
                    let first = automaton.scan(&regex.program, chars.as_slice(), from, true).unwrap();
                    assert_eq!(first == Scan::None, end.is_none(), "{pattern:?} {flag:?} {text:?} {from}, whether");
                }
                let kept = searcher.find_in(chars.as_slice(), from).unwrap();
                assert_eq!(kept, regex.find_in(chars.as_slice(), from).unwrap(), "{pattern:?} {flag:?} {text:?} {from}, kept");
                assert_eq!(searcher.is_match_in(chars.as_slice()).unwrap(), regex.is_match(text).unwrap());
            }
        }
    }
    assert!(with >= 24, "most of the patterns have an automaton: {with}");
}

/// Verifies: [DESIGN] RULES.md D1188 [ISO/IEC 9075-2:2023 §9.28 GR9a i]
/// a program with `^` or `$` of each line or with a back-reference has
/// no automaton, and a searcher of it finds what a search of each text
/// alone finds; one of the whole string's `^` and `$` has one, and so
/// has the wildcard of the flag `s`, which reads a CR before an LF as a
/// character of its own.
#[test]
fn programs_that_ask_more_of_a_position_have_none() {
    for (pattern, flag, has) in [("^a$", "", true), ("^a$", "m", false), ("a.b", "s", true), ("(a)\\1", "", false), ("a.b", "", true)] {
        let regex = Regex::new(pattern, flag).unwrap();
        assert_eq!(fits(&regex.program), has, "{pattern:?} {flag:?}");
        assert_eq!(regex.searcher().dfa.is_some(), has, "{pattern:?} {flag:?}");
        let mut searcher = regex.searcher();
        for text in ["a", "b\na\n", "a\r\nb", "aa", "axb", "a\rb", "a\r\r\nb", "a\nb"] {
            let chars: Vec<char> = text.chars().collect();
            assert_eq!(searcher.find_in(chars.as_slice(), 0).unwrap(), regex.find_in(chars.as_slice(), 0).unwrap(), "{pattern:?} {text:?}");
        }
    }
}

/// Verifies: [DESIGN] RULES.md D1188 an automaton past `OCTETS_MOST`
/// octets of states gives up, the searcher drops it, and the search goes on
/// without it to the same answers. For robustness, a state number past
/// the states is no state.
#[test]
fn past_its_states_it_gives_up_and_the_search_goes_on() {
    // Each count of `a` before the end is a state of its own.
    let regex = Regex::new("(a|b)*a(a|b){12}$", "").unwrap();
    let mut searcher = regex.searcher();
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    let mut gave_up = false;
    for _ in 0..400_usize {
        let text: String = (0_usize..40_usize)
            .map(|_| {
                state ^= state << 13_u32;
                state ^= state >> 7_u32;
                state ^= state << 17_u32;
                if state & 1 == 0 { 'a' } else { 'b' }
            })
            .collect();
        let chars: Vec<char> = text.chars().collect();
        assert_eq!(searcher.find_in(chars.as_slice(), 0).unwrap(), regex.find_in(chars.as_slice(), 0).unwrap(), "{text}");
        gave_up |= searcher.dfa.is_none();
    }
    assert!(gave_up, "the automaton outgrew its states");
    assert!(!Dfa::default().accepts(7));
}

/// Verifies: [DESIGN] RULES.md D1188 a state's threads are cut at the
/// first that matches, and the forks left to try behind it are dropped
/// with them, so they are not followed at the next position judged. After
/// a text that matches by its first alternative, a text with no match
/// still has none.
#[test]
fn the_ways_left_behind_a_match_are_dropped() {
    let regex = Regex::new("x(|$)", "").unwrap();
    let mut automaton = Dfa::default();
    let text = |t: &str| t.chars().collect::<Vec<char>>();
    assert_eq!(automaton.scan(&regex.program, text("x").as_slice(), 0, false).unwrap(), Scan::Ends(1));
    assert_eq!(automaton.scan(&regex.program, text("").as_slice(), 0, false).unwrap(), Scan::None);
    assert_eq!(automaton.scan(&regex.program, text("y").as_slice(), 0, false).unwrap(), Scan::None);
}

/// Verifies: [DESIGN] RULES.md D1188 a searcher asks its automaton
/// before a search for captures while at least half of the last window
/// of such searches found no match, and not while fewer did, the answers
/// the same either way; a search that asks only whether there is a match
/// is not counted.
///
/// MC/DC of the window's decision: a window of matches alone (not asked
/// after it), one of none alone (asked), and one of half and half (asked).
#[test]
fn a_searcher_asks_its_automaton_while_half_its_texts_have_no_match() {
    let regex = Regex::new("^a+(b)$", "").unwrap();
    let mut searcher = regex.searcher();
    let (yes, no): (Vec<char>, Vec<char>) = ("aab".chars().collect(), "aac".chars().collect());
    assert!(searcher.asks_first(), "at first");
    for _ in 0..64_usize {
        assert!(searcher.is_match_in(yes.as_slice()).unwrap());
        assert_eq!(searcher.find_in(yes.as_slice(), 0).unwrap(), regex.find_in(yes.as_slice(), 0).unwrap());
    }
    assert!(!searcher.asks_first(), "after a window of matches");
    for _ in 0..64_usize {
        assert_eq!(searcher.find_in(no.as_slice(), 0).unwrap(), None);
    }
    assert!(searcher.asks_first(), "after a window of none");
    for n in 0..64_usize {
        let text = if n % 2 == 0 { &yes } else { &no };
        assert_eq!(searcher.find_in(text.as_slice(), 0).unwrap(), regex.find_in(text.as_slice(), 0).unwrap());
    }
    assert!(searcher.asks_first(), "after a window of half and half");
}

/// Verifies: [DESIGN] (RULES.md D1312) a scan stops where nothing can
/// match any more. Of a program anchored at the string's start, a text
/// whose first characters no thread reads is given up within them,
/// however long it is, from the start and from a later position; one
/// that matches is read as far as its match needs. A program that may
/// begin anywhere, or may match the text's end, has threads or the end
/// left and reads on to the end, as before.
#[test]
fn a_scan_that_can_match_nothing_more_stops() {
    let read = |pattern: &str, flag: &str, text: &str, from: usize| {
        let (regex, chars) = (Regex::new(pattern, flag).unwrap(), text.chars().collect::<Vec<char>>());
        let mut automaton = Dfa::default();
        let found = automaton.scan(&regex.program, chars.as_slice(), from, false).unwrap();
        let theirs = pike::search(&regex.program, chars.as_slice(), from, true).unwrap();
        assert_eq!(found, theirs.map_or(Scan::None, |slots| Scan::Ends(slots[1].unwrap())), "{pattern:?} in {text:?} from {from}");
        automaton.read
    };
    let (host, long) = ("^https?://(www\\.)?([^/]+)/.*$", "x".repeat(500));
    assert_eq!(read(host, "s", &format!("ttp://a.test/{long}"), 0), 1, "no thread reads the first character");
    assert_eq!(read(host, "s", &format!("http:/a.test/{long}"), 0), 7, "none reads the seventh");
    assert_eq!(read(host, "s", &format!("http://a.test/{long}"), 3), 1, "no start but the string's");
    assert_eq!(read(host, "s", &format!("http://a.test/{long}"), 0), 514, "a match, read to its end");
    assert_eq!(read("^a$", "", &format!("b{long}"), 0), 1, "the end matches nothing either");
    assert_eq!(read("b", "", &long, 0), 500, "a match may begin at any character");
    assert_eq!(read("^a|$", "", &format!("b{long}"), 0), 501, "the text's end may match");
}

/// Verifies: [DESIGN] (RULES.md D1345, D3650) the automaton of a program
/// that reads the characters past ASCII in few classes keeps a step of
/// each class. After a text of such characters of two, three and four
/// octets it has kept them, a text of others past ASCII ends where the
/// matcher of threads ends, and after `é` it still finds no match of
/// `ü`. Of the wildcard without the flag `s` a text past ASCII read twice
/// makes no state the second time, and a newline past ASCII still ends
/// the match. A program of a category of letters, which has no classes,
/// keeps none.
#[test]
fn the_characters_past_ascii_share_a_step_of_their_class() {
    for (pattern, classed) in [("[^/]+", true), ("[é]+", true), (".+", true), ("\\p{L}+", false)] {
        let regex = Regex::new(pattern, "").unwrap();
        let mut automaton = Dfa::default();
        for text in ["é日\u{1F600}", "üé/ü", "ü", "αβ\u{2028}γ"] {
            let utf8 = crate::regex::Utf8::of(text);
            let theirs = pike::search(&regex.program, &utf8, 0, true).unwrap();
            let end = theirs.map_or(Scan::None, |slots| Scan::Ends(slots[1].unwrap()));
            assert_eq!(automaton.scan(&regex.program, &utf8, 0, false).unwrap(), end, "{pattern:?} {text:?}");
        }
        let kept = automaton.states.iter().any(|state| state.next[PAST..].iter().any(|&next| next != UNKNOWN));
        assert_eq!(kept, classed, "{pattern:?}");
    }
    let regex = Regex::new(".+", "").unwrap();
    let mut automaton = Dfa::default();
    let text = crate::regex::Utf8::of("пример текста\u{85}x");
    assert_eq!(automaton.scan(&regex.program, &text, 0, false).unwrap(), Scan::Ends("пример текста".len()));
    let states = automaton.states.len();
    let other = crate::regex::Utf8::of("другой текст\u{2029}");
    assert_eq!(automaton.scan(&regex.program, &other, 0, false).unwrap(), Scan::Ends("другой текст".len()));
    assert_eq!(automaton.states.len(), states, "no state is made anew");
}

/// Verifies: [DESIGN] (RULES.md D3850) a scan passes over the characters
/// the loop that takes the rest of a text holds once it waits in that
/// loop alone. A URL that ends in `/.*$` without the flag `s` is read to
/// its host's `/`, however long its line is, and found to match to its
/// end. A newline later in the
/// line is found and ends the match there, an LF, a CR before an LF and a
/// newline past ASCII each, read where the text lies and by characters;
/// a class begun anywhere goes on past a character it leaves out and
/// matches after it. Each end is the matcher of threads'.
#[test]
fn a_scan_passes_over_the_rest_a_loop_takes() {
    let scan = |pattern: &str, text: &str| {
        let (regex, chars) = (Regex::new(pattern, "").unwrap(), text.chars().collect::<Vec<char>>());
        let theirs = pike::search(&regex.program, chars.as_slice(), 0, true).unwrap();
        let wanted = theirs.as_ref().map_or(Scan::None, |slots| Scan::Ends(slots[1].unwrap()));
        let mut automaton = Dfa::default();
        assert_eq!(automaton.scan(&regex.program, chars.as_slice(), 0, false).unwrap(), wanted, "{pattern:?} in {text:?}");
        let read = automaton.read;
        assert_eq!(automaton.scan(&regex.program, chars.as_slice(), 0, true).unwrap() == Scan::None, wanted == Scan::None);
        let utf8 = crate::regex::Utf8::of(text);
        let octets = theirs.map_or(Scan::None, |slots| {
            Scan::Ends(text.char_indices().map(|(at, _)| at).chain([text.len()]).nth(slots[1].unwrap()).unwrap())
        });
        assert_eq!(Dfa::default().scan(&regex.program, &utf8, 0, false).unwrap(), octets, "{pattern:?} in {text:?}, where it lies");
        (wanted, read)
    };
    let (host, long) = ("^https?://(www\\.)?([^/]+)/.*$", "x\u{e9}".repeat(250));
    let url = format!("http://a.test/{long}");
    assert_eq!(scan(host, &url), (Scan::Ends(514), 14), "the line after the host is passed over");
    for newline in ["\n", "\r\n", "\u{85}", "\u{2028}"] {
        assert_eq!(scan(host, &format!("{url}{newline}x")).0, Scan::None, "{newline:?} ends the line");
    }
    let (found, read) = scan("[^b]*$", &format!("{long}b{long}"));
    assert_eq!(found, Scan::Ends(1001));
    assert!(read < 10, "a class begun anywhere passes over both runs: {read}");
}
