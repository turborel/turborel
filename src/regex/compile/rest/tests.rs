//! Unit tests of where the loop that takes the rest of a text stops, its
//! octets read a word at a time (RULES.md D3651, D4031, D4032).

use super::*;
use crate::regex::{Ascii, Regex, Utf8};

/// Loops that take the rest of a text: the wildcard's without `s` and as
/// XQuery 1.0 reads it, classes that leave out one octet, a range, octets
/// far apart, a mark and the greatest of ASCII, a character past ASCII,
/// and every character past ASCII with the controls of ASCII.
const LOOPS: [(&str, bool); 10] = [
    (".*$", false),
    (".*$", true),
    ("[^/]*$", false),
    ("[a-z]*$", false),
    ("[^\\t~]*$", false),
    ("[^!\u{7f}]*$", false),
    ("[^é]*$", false),
    ("[ -\u{7f}]*$", false),
    ("[^a-z\u{2028}]*$", false),
    ("[^ -~]*$", false),
];

/// The characters of the made texts: ASCII's least and greatest, letters,
/// marks, every newline of UTS #18 RL1.6, and characters past ASCII of
/// two, three and four octets.
const LETTERS: [char; 20] = [
    '\u{1}',
    '\u{7f}',
    'a',
    'q',
    'z',
    'A',
    '/',
    '~',
    '\t',
    ' ',
    '\n',
    '\u{b}',
    '\u{c}',
    '\r',
    'é',
    '\u{85}',
    '\u{2028}',
    '\u{2029}',
    '日',
    '\u{1F600}',
];

/// The next number of a fixed sequence (xorshift), so the texts are the
/// same every run.
fn next(state: &mut u64) -> usize {
    *state ^= *state << 13_u32;
    *state ^= *state >> 7_u32;
    *state ^= *state << 17_u32;
    usize::try_from(*state >> 33_u32).unwrap()
}

/// The characters a loop stops at, of a pattern ending in it.
fn stops_of(pattern: &str, line_feeds: bool) -> Stops {
    let regex = if line_feeds { Regex::xquery(pattern, "") } else { Regex::new(pattern, "") }.unwrap();
    regex.program.passed.stops.clone().unwrap()
}

/// Where the first character of `text` from octet `from` is that `set`
/// leaves out, its length if none is, read a character at a time.
fn first_left_out(set: &CharSet, text: &str, from: usize) -> usize {
    text.get(from..).unwrap().char_indices().find(|(_, c)| !set.contains(*c)).map_or(text.len(), |(at, _)| from.saturating_add(at))
}

/// Verifies: [DESIGN] RULES.md D3651, D4031 of loops of the wildcard and
/// of classes whose ASCII left out lies in one octet, a range, far apart
/// and at ASCII's top, of one leaving out characters past ASCII and of
/// one taking none of them, over texts made at random of up to 40
/// characters of one to four octets, from each character, where the first
/// character the loop stops at lies is where a scan a character at a time
/// finds it. The scan a word at a time finds it in a text read where it
/// lies and in one of ASCII alone, within a word, at its edges and past
/// the last whole word, and the end of the text where there is none, and
/// the scan of a text of characters finds the same character.
#[test]
fn a_scan_a_word_at_a_time_stops_where_one_a_character_at_a_time_does() {
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    let (mut stopped, mut passed) = (0_usize, 0_usize);
    for (pattern, line_feeds) in LOOPS {
        let stops = stops_of(pattern, line_feeds);
        for _ in 0..400_usize {
            let text: String = (0..next(&mut state) % 41).map(|_| LETTERS[next(&mut state).checked_rem(LETTERS.len()).unwrap()]).collect();
            for (from, _) in text.char_indices().chain([(text.len(), ' ')]) {
                let wanted = first_left_out(&stops.set, &text, from);
                assert_eq!(stops.first(&Utf8::of(&text), from, text.len()).unwrap(), wanted, "{pattern:?} in {text:?} from {from}");
                if let Some(ascii) = Ascii::of(&text) {
                    assert_eq!(stops.first(&ascii, from, text.len()).unwrap(), wanted, "{pattern:?} in ASCII {text:?} from {from}");
                }
                let chars: Vec<char> = text.chars().collect();
                let at = text.get(..from).unwrap().chars().count();
                let by_chars = stops.first(chars.as_slice(), at, chars.len()).unwrap();
                assert_eq!(
                    text.char_indices().map(|(o, _)| o).chain([text.len()]).nth(by_chars),
                    Some(wanted),
                    "{pattern:?} of characters"
                );
                if wanted < text.len() {
                    stopped = stopped.saturating_add(1);
                } else {
                    passed = passed.saturating_add(1);
                }
            }
        }
    }
    assert!(stopped >= 10_000 && passed >= 5_000, "stopped {stopped}, passed {passed}");
}

/// Verifies: [DESIGN] RULES.md D4031, D4032 the bounds of the ASCII a set
/// leaves out are its least such character and the one past its greatest,
/// both 0 of a set that leaves out none, and a word is marked as one that
/// may hold a character the loop stops at exactly where an octet of it is
/// within them, or is a lead the set may leave out a character of where it
/// has at most four, or is past ASCII where it has more. So of the
/// wildcard a word is marked of its newlines and of 0xC2 and 0xE2, which
/// begin NEL and the two separators, of `[^/]` of its `/` alone, of `[^é]`
/// of 0xC3 alone, of a class of four characters past ASCII of their four
/// leads, and of one of five or one that leaves out every character past
/// ASCII of any octet past it. That holds with the octet at each place of the word, and
/// a lead after octets past ASCII marks it while octets past ASCII that
/// are no such lead do not.
#[test]
fn a_word_is_marked_where_an_octet_may_begin_a_character_the_loop_stops_at() {
    assert_eq!(bounds(0), (0, 0));
    assert_eq!(bounds(1_u128 << 47_u32), (47, 48));
    assert_eq!(bounds((1_u128 << 10_u32) | (1_u128 << 13_u32)), (10, 14));
    assert_eq!(bounds(1_u128 | (1_u128 << 127_u32)), (0, 128));
    let (newlines, slash, e_acute) = (stops_of(".*$", false), stops_of("[^/]*$", false), stops_of("[^é]*$", false));
    let (ascii, few) = (stops_of("[ -\u{7f}]*$", false), stops_of("[^\u{e9}\u{2028}\u{10000}\u{800}]*$", false));
    let five = stops_of("[^\u{e9}\u{2028}\u{10000}\u{800}\u{400}]*$", false);
    for octet in 0..=u8::MAX {
        for at in 0..8_usize {
            let mut octets = *b"abcdefgh";
            *octets.get_mut(at).unwrap() = octet;
            let word = u64::from_le_bytes(octets);
            let wildcard = (0x0A..=0x0D).contains(&octet) || octet == 0xC2 || octet == 0xE2;
            assert_eq!(newlines.may_stop(word), wildcard, "{octet:#x} at {at} of the wildcard");
            assert_eq!(slash.may_stop(word), octet == b'/', "{octet:#x} at {at} of [^/]");
            assert_eq!(e_acute.may_stop(word), octet == 0xC3, "{octet:#x} at {at} of [^é]");
            assert_eq!(ascii.may_stop(word), !(b' '..0x80).contains(&octet), "{octet:#x} at {at} of ASCII past the controls");
            assert_eq!(few.may_stop(word), [0xC3, 0xE2, 0xF0, 0xE0].contains(&octet), "{octet:#x} at {at} of four leads");
            assert_eq!(five.may_stop(word), octet >= 0x80, "{octet:#x} at {at} of five leads");
        }
    }
    let mut each = [0x80_u8; 8];
    each[7] = 0xC2;
    assert!(newlines.may_stop(u64::from_le_bytes(each)), "a lead after octets past ASCII");
    assert!(!newlines.may_stop(u64::from_le_bytes([0xC3, 0xA9, 0xD0, 0xBF, 0xE3, 0x81, 0x82, 0xC1])), "no lead of a newline");
}
