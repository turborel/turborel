//! \[DESIGN\] What a regular expression is matched against: a text read a
//! character at a time by its position, a string's characters in memory
//! or a character large object read a chunk at a time (`regex/lob_text.rs`,
//! RULES.md D79); and what the matchers ask of one, a character, a line
//! boundary of UTS #18 RL1.6 [ISO/IEC 9075-2:2023 §9.28 GR9a i], whether
//! an instruction matches.
//!
//! A position is where a character begins, and the text says which
//! position is after a character and which before (`Text::after`,
//! `Text::before`). Of a vector of characters and of a large object the
//! positions count characters. Of a string read where it lies they
//! count its octets (`Utf8`, RULES.md D1189), so a matcher never adds
//! one to a position to pass a character.

use super::class::NEWLINES;
use super::compile::Inst;
use crate::error::Result;

/// A text the matchers read by position, its first character at 0.
pub trait Text {
    /// The position past its last character, which is how many
    /// characters it has where positions count characters.
    fn len(&self) -> usize;
    /// Whether it has none.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// The character at `at`, none at or past its end.
    ///
    /// # Errors
    ///
    /// As reading the text fails: SQLCODE -910 of a large object whose
    /// chunk cannot be read.
    fn at(&self, at: usize) -> Result<Option<char>>;
    /// Characters `from` to `to`, if it holds them in memory together, so
    /// a back-reference compares them at once; none if it reads them one
    /// at a time.
    fn held(&self, _from: usize, _to: usize) -> Option<&[char]> {
        None
    }
    /// The position after the character at `at`.
    #[inline]
    fn after(&self, at: usize) -> usize {
        at.saturating_add(1)
    }
    /// The position of the character before `at`, none at the start.
    #[inline]
    fn before(&self, at: usize) -> Option<usize> {
        at.checked_sub(1)
    }
    /// \[DESIGN\] (RULES.md D1311) Its octets as UTF-8, if it holds them
    /// in memory and its positions count them, so a matcher may read a
    /// character of ASCII as its octet; none of any other text.
    #[inline]
    fn octets(&self) -> Option<&[u8]> {
        None
    }
}

impl Text for [char] {
    fn len(&self) -> usize {
        <[char]>::len(self)
    }
    #[inline]
    fn at(&self, at: usize) -> Result<Option<char>> {
        Ok(self.get(at).copied())
    }
    fn held(&self, from: usize, to: usize) -> Option<&[char]> {
        self.get(from..to)
    }
}

/// \[DESIGN\] (RULES.md D1188) A string of ASCII characters alone, read
/// where it lies: its octets are its characters, so no vector of
/// characters is made of it to match it.
#[derive(Debug, Clone, Copy)]
pub struct Ascii<'t>(&'t str);

impl<'t> Ascii<'t> {
    /// `text`, if every character of it is ASCII's.
    pub fn of(text: &'t str) -> Option<Ascii<'t>> {
        all_ascii(text.as_bytes()).then_some(Ascii(text))
    }

    /// \[DESIGN\] (RULES.md D1347) `text`, every octet of which the
    /// caller found to be one of ASCII (`first_past_ascii`); of any other,
    /// none, as `of` gives.
    pub fn of_known(text: &'t str, ascii: bool) -> Option<Ascii<'t>> {
        ascii.then_some(Ascii(text))
    }

    /// Its characters `from` to `to`, the empty string past its end.
    pub fn span(&self, from: usize, to: usize) -> &'t str {
        self.0.get(from..to).unwrap_or_default()
    }
}

impl Text for Ascii<'_> {
    fn len(&self) -> usize {
        self.0.len()
    }
    #[inline]
    fn at(&self, at: usize) -> Result<Option<char>> {
        Ok(self.0.as_bytes().get(at).map(|&octet| char::from(octet)))
    }
    #[inline]
    fn octets(&self) -> Option<&[u8]> {
        Some(self.0.as_bytes())
    }
}

/// The high bit of each octet of a word.
const HIGH_BITS: u64 = 0x8080_8080_8080_8080;

/// \[DESIGN\] (RULES.md D1346) Whether every octet of `octets` is one of
/// ASCII, read a word at a time to its last whole word with no test
/// between words, the few octets after it one at a time. A subject's
/// octets are tested so once a call of a regular expression function,
/// and one of a hundred octets read an octet at a time past its first
/// sixty-four cost about as much as the call's search.
pub(super) fn all_ascii(octets: &[u8]) -> bool {
    let (words, rest) = octets.as_chunks::<8>();
    let high = words.iter().fold(0_u64, |seen, word| seen | u64::from_ne_bytes(*word));
    high & HIGH_BITS == 0 && rest.is_ascii()
}

/// \[DESIGN\] (RULES.md D1347) Where the first octet of `octets` at
/// `from` or after lies that is no character of ASCII, read a word at a
/// time, the few octets after the last whole word one at a time; the
/// length of `octets` if there is none. A vector's strings lie one after
/// another, so their octets are read so once for them all, each string
/// of ASCII where the next such octet lies at its end or past it.
pub fn first_past_ascii(octets: &[u8], from: usize) -> usize {
    let tail = octets.get(from..).unwrap_or_default();
    let (words, rest) = tail.as_chunks::<8>();
    for (w, word) in words.iter().enumerate() {
        let high = u64::from_le_bytes(*word) & HIGH_BITS;
        if high != 0 {
            let within = usize::try_from(high.trailing_zeros() >> 3_u32).unwrap_or(0);
            return from.saturating_add(w.saturating_mul(8)).saturating_add(within);
        }
    }
    let whole = words.len().saturating_mul(8);
    from.saturating_add(rest.iter().position(|octet| !octet.is_ascii()).map_or(tail.len(), |at| whole.saturating_add(at)))
}

/// \[DESIGN\] (RULES.md D1189) A character string read where it lies,
/// whatever its characters. A position is the octet a character begins
/// at, so the character there is decoded as it is read, a character of
/// ASCII by one test of its octet, and what a match spans is cut out of
/// the string with no character counted.
#[derive(Debug, Clone, Copy)]
pub struct Utf8<'t>(&'t str);

/// The octets below this one are each a character of ASCII.
pub(super) const PAST_ASCII: u8 = 0x80;

/// The bits that mark an octet as one that goes on a character, and
/// their value in such an octet.
const GOES_ON: (u8, u8) = (0xC0, 0x80);

impl<'t> Utf8<'t> {
    /// `text`, read where it lies.
    pub fn of(text: &'t str) -> Utf8<'t> {
        Utf8(text)
    }

    /// The string from position `from` to position `to`, the empty
    /// string if either is no position of it.
    pub fn span(&self, from: usize, to: usize) -> &'t str {
        self.0.get(from..to).unwrap_or_default()
    }

    /// The string itself.
    pub fn text(&self) -> &'t str {
        self.0
    }
}

impl Text for Utf8<'_> {
    fn len(&self) -> usize {
        self.0.len()
    }
    #[inline]
    fn at(&self, at: usize) -> Result<Option<char>> {
        let Some(&first) = self.0.as_bytes().get(at) else { return Ok(None) };
        if first < PAST_ASCII {
            return Ok(Some(char::from(first)));
        }
        Ok(self.0.get(at..).and_then(|rest| rest.chars().next()))
    }
    #[inline]
    fn after(&self, at: usize) -> usize {
        let octets = self.0.as_bytes();
        let mut next = at.saturating_add(1);
        while octets.get(next).is_some_and(|octet| octet & GOES_ON.0 == GOES_ON.1) {
            next = next.saturating_add(1);
        }
        next
    }
    #[inline]
    fn before(&self, at: usize) -> Option<usize> {
        let octets = self.0.as_bytes();
        let mut last = at.checked_sub(1)?;
        while last > 0 && octets.get(last).is_some_and(|octet| octet & GOES_ON.0 == GOES_ON.1) {
            last = last.saturating_sub(1);
        }
        Some(last)
    }
    #[inline]
    fn octets(&self) -> Option<&[u8]> {
        Some(self.0.as_bytes())
    }
}

/// Characters `from` to `to` of a text, a text of their own: what
/// fn:replace replaces within one match [ISO/IEC 9075-2:2023 §9.29].
pub struct Window<'t, T: Text + ?Sized> {
    text: &'t T,
    from: usize,
    to: usize,
}

impl<'t, T: Text + ?Sized> Window<'t, T> {
    /// Characters `from` to `to` of `text`, cut to its end.
    pub fn new(text: &'t T, from: usize, to: usize) -> Window<'t, T> {
        let to = to.min(text.len());
        Window { text, from: from.min(to), to }
    }
}

impl<T: Text + ?Sized> Text for Window<'_, T> {
    fn len(&self) -> usize {
        self.to.saturating_sub(self.from)
    }
    fn at(&self, at: usize) -> Result<Option<char>> {
        if at >= self.len() {
            return Ok(None);
        }
        self.text.at(self.from.saturating_add(at))
    }
    fn held(&self, from: usize, to: usize) -> Option<&[char]> {
        if to > self.len() {
            return None;
        }
        self.text.held(self.from.saturating_add(from), self.from.saturating_add(to))
    }
    fn after(&self, at: usize) -> usize {
        self.text.after(self.from.saturating_add(at)).saturating_sub(self.from)
    }
    fn before(&self, at: usize) -> Option<usize> {
        let before = self.text.before(self.from.saturating_add(at))?;
        before.checked_sub(self.from)
    }
}

/// The character before `at`, none at the start.
fn before<T: Text + ?Sized>(text: &T, at: usize) -> Result<Option<char>> {
    match text.before(at) {
        Some(b) => text.at(b),
        None => Ok(None),
    }
}

/// Whether `c` is one of a newline sequence's characters.
fn newline(c: Option<char>) -> bool {
    c.is_some_and(|c| NEWLINES.contains(&c))
}

/// Whether `at` is between a CR and an LF, no line boundary \[UTS #18
/// RL1.6\].
fn within_crlf<T: Text + ?Sized>(text: &T, at: usize) -> Result<bool> {
    Ok(before(text, at)? == Some('\r') && text.at(at)? == Some('\n'))
}

/// Where `^` and `$` match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Lines {
    /// At the string's start and end alone.
    Whole,
    /// Multi-line, at each line's, a line ended by a newline sequence
    /// [§9.28 GR9a i; UTS #18 RL1.6].
    Each,
    /// Multi-line, at each line's, a line ended by a line feed alone
    /// [XQueryFO §7.6.1, §7.6.1.1].
    EachLineFeed,
}

/// \[F&O 3.1 §5.6.1.1, §5.6.2; §9.28 GR9a i\] Whether `^` matches at `at`:
/// the string's start; and multi-line, after a newline sequence but at the
/// string's end, or of `EachLineFeed` after a line feed [XQueryFO
/// §7.6.1.1].
pub(super) fn line_start<T: Text + ?Sized>(text: &T, at: usize, lines: Lines) -> Result<bool> {
    if at == 0 {
        return Ok(true);
    }
    match lines {
        Lines::Whole => Ok(false),
        Lines::EachLineFeed => Ok(before(text, at)? == Some('\n')),
        Lines::Each => {
            if at >= text.len() || !newline(before(text, at)?) {
                return Ok(false);
            }
            Ok(!within_crlf(text, at)?)
        }
    }
}

/// \[F&O 3.1 §5.6.1.1, §5.6.2; §9.28 GR9a i\] Whether `$` matches at `at`:
/// the string's end; and multi-line, before a newline sequence, the
/// string's end only if no newline ends it; or of `EachLineFeed` before a
/// line feed, and at the string's end [XQueryFO §7.6.1.1].
pub(super) fn line_end<T: Text + ?Sized>(text: &T, at: usize, lines: Lines) -> Result<bool> {
    let end = text.len();
    match lines {
        Lines::Whole => Ok(at == end),
        Lines::EachLineFeed => Ok(at == end || text.at(at)? == Some('\n')),
        Lines::Each => {
            if at == end {
                return Ok(!newline(before(text, end)?));
            }
            Ok(newline(text.at(at)?) && !within_crlf(text, at)?)
        }
    }
}

/// Whether `inst`, one that matches a character, matches the one at `at`.
#[inline]
pub(super) fn one<T: Text + ?Sized>(inst: &Inst, text: &T, at: usize) -> Result<bool> {
    let Some(c) = text.at(at)? else { return Ok(false) };
    Ok(match inst {
        Inst::Char(want) => c == *want,
        Inst::Set(set) => set.contains(c),
        Inst::AnyButCrlf => !(c == '\r' && text.at(text.after(at))? == Some('\n')),
        Inst::LineStart(_)
        | Inst::LineEnd(_)
        | Inst::Split(..)
        | Inst::Jump(_)
        | Inst::Save(_)
        | Inst::BackRef(_)
        | Inst::LoopEnter(_)
        | Inst::LoopCheck(_)
        | Inst::Match => false,
    })
}

// Unit tests: a string read where it lies against its characters
// (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D1346: the test of every octet being
    /// one of ASCII, a word at a time, says what the test of each octet
    /// says, of every length to past five words and an octet past ASCII
    /// at every place, in a whole word and in the few octets after the
    /// last; and a string is read as one of ASCII by it.
    #[test]
    fn ascii_is_tested_a_word_at_a_time_as_an_octet_at_a_time() {
        for len in 0..44_usize {
            let ascii = vec![b'a'; len];
            assert!(all_ascii(&ascii), "{len}");
            for at in 0..len {
                let mut past = ascii.clone();
                past[at] = 0xC3;
                assert!(!all_ascii(&past), "{len} {at}");
            }
        }
        assert!(Ascii::of("http://a.test/abcdefghij").is_some());
        assert!(Ascii::of("http://a.test/abcdefghé").is_none());
    }

    /// Verifies: [DESIGN] RULES.md D1347: where the first octet past ASCII
    /// lies, read a word at a time from any place, is where the first one
    /// read an octet at a time lies: of every length to past five words,
    /// an octet past ASCII at every place or none, two of them side by side
    /// in one word and apart, the empty
    /// string, and a place past the end.
    #[test]
    fn the_first_octet_past_ascii_is_found_a_word_at_a_time() {
        let naive = |octets: &[u8], from: usize| (from..octets.len()).find(|&at| !octets[at].is_ascii()).unwrap_or(octets.len().max(from));
        for len in 0..44_usize {
            let ascii = vec![b'a'; len];
            let mut cases = vec![ascii.clone()];
            for at in 0..len {
                let mut past = ascii.clone();
                past[at] = 0xC3;
                cases.push(past.clone());
                for apart in [1_usize, 9] {
                    let other = at.saturating_add(apart);
                    if other < len {
                        let mut two = past.clone();
                        two[other] = 0xA9;
                        cases.push(two);
                    }
                }
            }
            for case in &cases {
                for from in 0..=len {
                    assert_eq!(first_past_ascii(case, from), naive(case, from), "{case:?} from {from}");
                }
            }
        }
        assert_eq!(first_past_ascii(b"", 0), 0_usize);
        assert_eq!(first_past_ascii("aé".as_bytes(), 1), 1_usize);
    }

    /// Verifies: [DESIGN] RULES.md D1189: a string read where it lies
    /// gives at each position the character that begins there, of one,
    /// two, three or four octets, and none within a character or past
    /// its end; the position after a character and the one before a
    /// position step over a character's octets; what two positions span
    /// is cut out as it is, and nothing where one is within a character;
    /// a window of it reads and steps from its own start; and a vector
    /// of characters steps by one.
    #[test]
    fn a_string_read_where_it_lies_is_read_by_the_octets_its_characters_begin_at() {
        let string = "aé€\u{10348}b";
        let (text, starts) = (Utf8::of(string), [0_usize, 1, 3, 6, 10]);
        assert_eq!((text.len(), text.text()), (11, string));
        for (n, c) in string.chars().enumerate() {
            assert_eq!(text.at(starts[n]).unwrap(), Some(c), "character {n}");
            assert_eq!(text.after(starts[n]), starts.get(n + 1).copied().unwrap_or(11), "after character {n}");
            assert_eq!(text.before(starts[n]), n.checked_sub(1).map(|before| starts[before]), "before character {n}");
        }
        assert_eq!(text.before(11), Some(10));
        for within in [2_usize, 4, 5, 7, 8, 9, 11, 12] {
            assert_eq!(text.at(within).unwrap(), None, "position {within}");
        }
        assert_eq!((text.span(1, 6), text.span(2, 6), text.span(6, 12)), ("é€", "", ""));
        let window = Window::new(&text, 1, 10);
        assert_eq!((window.len(), window.at(0).unwrap(), window.at(2).unwrap(), window.at(9).unwrap()), (9, Some('é'), Some('€'), None));
        assert_eq!((window.after(0), window.after(2), window.before(2), window.before(0)), (2, 5, Some(0), None));
        let chars: Vec<char> = string.chars().collect();
        assert_eq!((chars.as_slice().after(2), chars.as_slice().before(2), chars.as_slice().before(0)), (3, Some(1), None));
    }
}
