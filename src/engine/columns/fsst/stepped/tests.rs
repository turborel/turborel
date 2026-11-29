//! Unit tests of a LIKE pattern's machine stepped over codes
//! (`stepped.rs`).

use std::sync::atomic::{AtomicUsize, Ordering};

use super::super::{MOST_OWN, MOST_SYMBOLS, Table, Tables};
use super::*;
use crate::value::LikePattern;
use crate::value::like::fixtures::{PATTERNS, strings};

/// `table` as a chunk reads it.
fn read(table: &Table) -> Symbols {
    let mut written = Vec::new();
    table.write(&mut written);
    Symbols::read(&written).unwrap().0
}

/// The codes of `text` by `table`.
fn coded(table: &Table, text: &[u8]) -> Vec<u8> {
    let mut codes = Vec::new();
    table.encode(text, &mut codes);
    codes
}

/// The steps of `pattern`, with `escape` if given, by `symbols`.
fn steps_of(symbols: &Symbols, pattern: &str, escape: Option<char>) -> Steps {
    symbols.steps(&LikePattern::new(pattern, escape).unwrap().machine().unwrap())
}

/// A table whose symbols the pieces of `PATTERNS` straddle, begin inside
/// and end inside, with no symbol of `a` alone nor of `c`, so those are
/// escaped where no longer symbol takes them.
fn straddled() -> Table {
    Table::of([&b"ab"[..], b"ba", b"aab", b"bb", b"b", b"abab", b"bca"].map(<[u8]>::to_vec).to_vec())
}

/// Verifies: [X3.135-1986 §5.14 GR5] (RULES.md D1251) a pattern's steps
/// match every string of three octets, of seven at most, by its codes
/// alone, as the pattern matches the string. That holds by a table of
/// symbols the pieces straddle, with octets escaped, and by a table
/// chosen of the strings themselves, of symbols of several octets. Each shape of
/// pattern is among them, a piece that begins again inside itself and a
/// last piece found more than once too.
#[test]
fn steps_match_codes_as_the_pattern_matches_their_text() {
    let values = strings(b"abc", 7);
    let texts: Vec<&[u8]> = values.iter().map(Vec::as_slice).collect();
    let chosen = Table::chosen(&texts);
    assert!(chosen.symbols.iter().any(|s| s.len() > 2), "symbols of several octets: {:?}", chosen.symbols);
    let hand = straddled();
    let escapes = values.iter().filter(|v| coded(&hand, v).contains(&ESCAPE)).count();
    assert!(escapes.saturating_mul(2) > values.len(), "most strings have an octet escaped: {escapes}");
    for (table, what) in [(&hand, "straddled"), (&chosen, "chosen")] {
        let symbols = read(table);
        for p in PATTERNS {
            let pattern = LikePattern::new(p, None).unwrap();
            let steps = symbols.steps(&pattern.machine().unwrap());
            for v in &values {
                let text = std::str::from_utf8(v).unwrap();
                assert_eq!(steps.matches(&coded(table, v)), Some(pattern.matches(text)), "{what}: {text:?} LIKE {p:?}");
            }
        }
    }
}

/// A table of a symbol pieces end inside, a start of it and its first
/// octet, so `b` and `c` alone are escaped.
fn nested() -> Table {
    Table::of([&b"xabcx"[..], b"ab", b"x"].map(<[u8]>::to_vec).to_vec())
}

/// Verifies: [X3.135-1986 §5.14 GR5] (RULES.md D1251) a piece that ends
/// inside a symbol is found, the octets after it in the symbol stepping
/// on. They step into the state that accepts whatever follows, into the
/// piece after it, which may end in the same symbol, and into a last
/// piece, which the symbol's own octets past it then leave. A first piece
/// and a pattern of no `%` inside one symbol are found too.
#[test]
fn a_piece_is_found_inside_a_symbol() {
    let table = nested();
    let symbols = read(&table);
    let matched = |pattern: &str, text: &[u8]| steps_of(&symbols, pattern, None).matches(&coded(&table, text));
    assert_eq!(coded(&table, b"xabcx"), [0], "one symbol");
    assert_eq!(matched("%ab%", b"xabcx"), Some(true), "ended inside, the rest accepted");
    assert_eq!(matched("%a%c%", b"xabcx"), Some(true), "two pieces in one symbol");
    assert_eq!(matched("%a%c", b"xabcx"), Some(false), "the last piece left by the symbol's last octet");
    assert_eq!(matched("%a%cx", b"xabcx"), Some(true));
    assert_eq!(matched("xab%", b"xabcx"), Some(true), "a first piece inside");
    assert_eq!(matched("xabcx", b"xabcx"), Some(true));
    assert_eq!(matched("xabc", b"xabcx"), Some(false), "an octet more than the pattern");
}

/// Verifies: [X3.135-1986 §5.14 GR2a, GR5] (RULES.md D1251) an escaped
/// octet steps the machine by itself, the escape stepping nothing, so a
/// piece is found across a symbol and an escaped octet. An escaped octet
/// 255 quotes nothing. An ESCAPE character's `%` is an octet of a piece
/// like any other.
#[test]
fn an_escaped_octet_steps_by_itself() {
    let table = nested();
    let symbols = read(&table);
    let matched = |pattern: &str, text: &[u8]| steps_of(&symbols, pattern, None).matches(&coded(&table, text));
    assert_eq!(coded(&table, b"abc"), [1, ESCAPE, b'c'], "an octet escaped");
    assert_eq!(matched("%bc%", b"abc"), Some(true), "a piece across a symbol and an escaped octet");
    assert_eq!(matched("%c", b"abc"), Some(true));
    assert_eq!(matched("%b", b"abc"), Some(false));
    let high = [b'a', b'b', 255, 0, 255, 255, b'x'];
    assert_eq!(coded(&table, &high), [1, ESCAPE, 255, ESCAPE, 0, ESCAPE, 255, ESCAPE, 255, 2]);
    let machine = LikePattern::new("%x", None).unwrap().machine().unwrap();
    assert_eq!(symbols.steps(&machine).matches(&coded(&table, &high)), Some(true), "an escaped 255 quotes nothing");
    let escaped = steps_of(&symbols, "%b!%c%", Some('!'));
    assert_eq!(escaped.matches(&coded(&table, b"ab%cx")), Some(true), "an ESCAPE character's `%` is an octet of a piece");
    assert_eq!(escaped.matches(&coded(&table, b"abxcx")), Some(false));
}

/// Kernels whose skip, of 64 codes a step, is the portable body, as a
/// wider one is held to it (`support/src/kernels/skips.rs`), counting
/// the skips.
#[derive(Default)]
struct Skipping(AtomicUsize);

impl Kernels for Skipping {
    fn name(&self) -> &'static str {
        "SKIPPING"
    }
    fn skip_codes(&self, codes: &[u8], len: usize, stops: &Stops) -> (usize, bool) {
        self.0.fetch_add(1, Ordering::Relaxed);
        crate::kernels::portable::skip::skip_codes(codes, len, stops)
    }
    fn skip_block(&self) -> usize {
        64
    }
}

/// Patterns whose start `x`, the filler of a text, leaves or not, of
/// pieces first, last and between. Of `%ab`, the filler leaves a state
/// for the start, which a skip of the start's stops would pass over.
const SKIPPED: [&str; 11] = ["%ab%", "%ab", "%aab", "%a%b%", "%c%", "ab%", "%", "a%b%c", "%bc%", "%x", "x%"];

/// A check of a text's codes, named by what the second makes.
type Check<'a> = dyn Fn(&mut Vec<u8>, &dyn Fn() -> String) + 'a;

/// The texts of `len` codes `same` checks. They are every code value at
/// each place either side of a step's edges after runs of 0 to 3 escapes,
/// and the text ended in runs of 1 to 4.
fn each_text_of(len: usize, same: &Check<'_>) {
    for place in [0_usize, 1, 30, 31, 32, 33, 62, 63, 64].into_iter().filter(|&at| at < len) {
        for run in (0..=3).filter(|&r| r <= place) {
            for value in 0..=u8::MAX {
                let mut codes = vec![2; len];
                codes[place.saturating_sub(run)..place].fill(ESCAPE);
                codes[place] = value;
                same(&mut codes, &|| format!("{value} at {place} of {len} after {run} escapes"));
            }
        }
    }
    for run in 1..=4 {
        let mut codes = vec![2; len];
        codes[len.saturating_sub(run)..].fill(ESCAPE);
        same(&mut codes, &|| format!("{len} ending in {run} escapes"));
    }
}

/// Verifies: [X3.135-1986 §5.14 GR2a, GR5] (RULES.md D1359) a pattern's
/// steps match a text with each run of their start skipped as they do
/// reading each code. That holds of every code value, codes of no symbol
/// among them, at each place either side of a step's edges of 31, 32, 33,
/// 63, 64 and 65 codes, after runs of 0 to 3 escapes, an even run quoting
/// an escape. It holds of texts that end in runs of escapes. The codes
/// after a text, which a skip may read, are never judged.
#[test]
fn a_skipped_start_matches_as_each_code_read() {
    let symbols = read(&nested());
    let skipping = Skipping::default();
    let kernels: &dyn Kernels = &skipping;
    for p in SKIPPED {
        let steps = steps_of(&symbols, p, None);
        let same = |codes: &mut Vec<u8>, what: &dyn Fn() -> String| {
            let (len, read) = (codes.len(), steps.matches(codes.as_slice()));
            codes.extend([1, ESCAPE].repeat(32));
            assert_eq!(steps.matches_on((codes.as_slice(), len), Some(kernels)), read, "{p:?}: {}", what());
        };
        for len in [31_usize, 32, 33, 63, 64, 65] {
            each_text_of(len, &same);
        }
    }
    assert!(skipping.0.load(Ordering::Relaxed) > 0, "skipped");
}

/// Verifies: [DESIGN] RULES.md D1359. A text is skipped once a run of
/// the start, from its first code and again where a step returns to the
/// start.
#[test]
fn each_run_of_the_start_is_skipped_once() {
    let symbols = read(&nested());
    let ends = steps_of(&symbols, "%ab", None);
    let counted = |codes: &[u8]| {
        let skipping = Skipping::default();
        let kernels: &dyn Kernels = &skipping;
        let matched = ends.matches_on((codes, codes.len()), Some(kernels));
        (matched, skipping.0.load(Ordering::Relaxed))
    };
    let mut codes = vec![2; 100];
    assert_eq!(counted(&codes), (Some(false), 1), "one run");
    codes[40] = 1;
    assert_eq!(counted(&codes), (Some(false), 2), "`ab`, then the start again");
    codes[99] = 1;
    assert_eq!(counted(&codes), (Some(true), 2), "the second run stopped by the last code");
    codes[70] = 1;
    assert_eq!(counted(&codes), (Some(true), 3), "three runs");
}

/// Verifies: [DESIGN] RULES.md D1251. Codes that end in an escape, or
/// hold a code of no symbol, match as none, so their chunk is decoded
/// and raises what is malformed. That is not so past where the text is
/// known to match or not, where no more of it is read. A table of every
/// symbol a table holds leaves no code but the escape of no symbol.
#[test]
fn malformed_codes_match_as_none() {
    let table = Table::of([&b"ab"[..], b"x"].map(<[u8]>::to_vec).to_vec());
    let symbols = read(&table);
    let within = steps_of(&symbols, "%ab%", None);
    assert_eq!(within.matches(&[1, ESCAPE]), None, "ends in an escape");
    assert_eq!(within.matches(&[1, 2]), None, "no symbol 2");
    assert_eq!(within.matches(&[1, 200, 0]), None, "nor 200");
    assert_eq!(within.matches(&[0, 2, ESCAPE]), Some(true), "known to match before them");
    let first = steps_of(&symbols, "ab%x", None);
    assert_eq!(first.matches(&[1, 2, ESCAPE]), Some(false), "known not to match before them");
    assert_eq!(first.matches(&[0, ESCAPE]), None);
    assert_eq!(within.matches(&[]), Some(false));
    assert_eq!(steps_of(&symbols, "%", None).matches(&[ESCAPE]), Some(true), "`%` reads nothing");
    let of = |most: usize| Table::of((0..most).map(|n| vec![b'a', u8::try_from(n).unwrap()]).collect());
    let all = steps_of(&read(&of(MOST_SYMBOLS)), "%a?%", None);
    assert_eq!(all.matches(&[63]), Some(true), "the symbol `a?`");
    assert_eq!(all.matches(&[254]), Some(false), "the last symbol of a full table is one");
    let fewer = steps_of(&read(&of(MOST_OWN)), "%a?%", None);
    assert_eq!(fewer.matches(&[63]), Some(true), "the last symbol of a table a chunk held");
    assert_eq!(fewer.matches(&[64]), None, "and none past it");
}

/// The bytes of a chunk of no value that holds `table` in itself.
fn holding(table: &Table) -> Vec<u8> {
    let mut bytes = Vec::new();
    table.write(&mut bytes);
    bytes.extend_from_slice(&[0; 4]);
    bytes
}

/// The texts of the chunk `bytes` hold, of no value, read by its own
/// table.
fn own(bytes: &[u8]) -> Coded<'_> {
    Coded::parse(bytes, 0, Tables::default()).unwrap()
}

/// The texts of the chunk `marked` holds, of no value, read by `group`.
fn shared<'a>(marked: &'a [u8], group: &'a Arc<Symbols>) -> Coded<'a> {
    Coded::parse(marked, 0, Tables { group: Some(group), own: None }).unwrap()
}

/// Verifies: [DESIGN] RULES.md D1251. A scan's steps are made once a LIKE
/// and a table of symbols, and found again while its chunks' tables are
/// the same. They are made again of another table, by which they match as
/// that table codes. They are kept apart by the LIKE's place.
#[test]
fn steps_are_made_once_a_pattern_and_a_table() {
    let (one, other) = (Table::of(vec![b"ab".to_vec(), b"c".to_vec()]), Table::of(vec![b"c".to_vec(), b"ab".to_vec()]));
    let (one_held, other_held) = (holding(&one), holding(&other));
    let (first, second) = (own(&one_held), own(&other_held));
    let machine = LikePattern::new("%ab%", None).unwrap().machine().unwrap();
    let ends = LikePattern::new("%c", None).unwrap().machine().unwrap();
    let mut stepped = Stepped::default();
    for _ in 0_u8..3_u8 {
        assert_eq!(stepped.of(4, &first, &machine).unwrap().matches(&[0]), Some(true));
    }
    assert_eq!(stepped.made, 1, "found again");
    assert_eq!(stepped.of(4, &second, &machine).unwrap().matches(&[0]), Some(false), "code 0 is `c` by the other table");
    assert_eq!(stepped.of(4, &second, &machine).unwrap().matches(&[1]), Some(true));
    assert_eq!(stepped.made, 2, "made again of another table");
    assert_eq!(stepped.of(7, &second, &ends).unwrap().matches(&[1, 0]), Some(true), "another LIKE of the scan");
    assert_eq!(stepped.of(4, &second, &machine).unwrap().matches(&[1, 0]), Some(true));
    assert_eq!(stepped.of(7, &second, &ends).unwrap().matches(&[0, 1]), Some(false));
    assert_eq!(stepped.made, 3, "each kept by its place");
}

/// Verifies: [DESIGN] RULES.md D1342. The steps of a LIKE over chunks
/// coded by their group's table are found again by the table being the
/// very one, each chunk of the group giving it. They are made again of
/// the next group's table, by which its codes match as that table codes.
/// They are made of a chunk that holds a table in itself, found again by
/// its symbols, and made again of the group's after that. A chunk coded
/// by its group's table read with none is refused.
///
/// The decision `Of::is` is shown so. A group's table held and the same
/// given is found. A group's held and another group's given is made. A
/// group's held and a chunk's own given is made. A chunk's own held and a
/// group's given is made.
#[test]
fn steps_of_a_groups_table_are_found_by_the_table_itself() {
    let (table, other) = (Table::of(vec![b"ab".to_vec(), b"c".to_vec()]), Table::of(vec![b"c".to_vec(), b"ab".to_vec()]));
    let (one, next) = (Arc::new(read(&table)), Arc::new(read(&other)));
    let (marked, held) = ([0_u8; 5], holding(&table));
    let machine = LikePattern::new("%ab%", None).unwrap().machine().unwrap();
    let mut stepped = Stepped::default();
    for _ in 0_u8..3_u8 {
        assert_eq!(stepped.of(4, &shared(&marked, &one), &machine).unwrap().matches(&[1, 0]), Some(true));
    }
    assert_eq!(stepped.made, 1, "found again by each chunk of the group");
    assert_eq!(stepped.of(4, &shared(&marked, &next), &machine).unwrap().matches(&[0]), Some(false), "code 0 is `c` by the next");
    assert_eq!(stepped.made, 2, "made again of the next group's table");
    let alone = shared(&held, &next);
    assert!(alone.shared().is_none(), "a chunk that holds a table is read by its own");
    assert_eq!(stepped.of(4, &alone, &machine).unwrap().matches(&[0]), Some(true));
    assert_eq!(stepped.made, 3, "made of a chunk's own table");
    assert_eq!(stepped.of(4, &own(&held), &machine).unwrap().matches(&[0]), Some(true));
    assert_eq!(stepped.made, 3, "found again by its symbols");
    assert_eq!(stepped.of(4, &shared(&marked, &next), &machine).unwrap().matches(&[1]), Some(true));
    assert_eq!(stepped.made, 4, "made again of the group's");
    assert!(Coded::parse(&marked, 0, Tables::default()).is_err(), "no table to read it by");
}
