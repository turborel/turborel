//! \[DESIGN\] (RULES.md D1188, D3651, D3850) Where a program takes the rest of a
//! text. That is a greedy loop of one character, after which nothing is
//! asked but that the string ends there. `.*$` is one, under the flag `s`
//! or not, and so are the end of `(.+)$` and `[ab]*$`. From the loop's
//! first instruction the way preferred takes every character its set
//! holds. If it reaches the string's end, `$` holds there and the match is
//! found; if it stops at a character its set leaves out, `$` fails there
//! and at every position before, where a shorter way stops. So a matcher
//! that goes back need not walk the characters: a loop of every character
//! goes to the string's end at once, and one of a set goes there if none
//! of the rest is a character the set leaves out, found by a scan of
//! their octets (`Stops`, `regex/bounded.rs`). The automaton passes over
//! the characters such a loop holds the same way (`regex/dfa.rs`, RULES.md
//! D3850), and so do the steps of a pattern matched in one pass
//! (`regex/onepass.rs`, RULES.md D4030).
//!
//! \[DESIGN\] (RULES.md D4031) The scan reads the octets a word of eight
//! at a time. A word whose octets are all characters of ASCII outside the
//! bounds of the ASCII the set leaves out holds no character it stops
//! at, and is passed whole. That is told of the word at once by the test
//! of Anderson's "Bit Twiddling Hacks" for a byte between two values, and
//! of the octets past ASCII by his test for a byte equal to each lead of
//! a character past ASCII the set leaves out, of a set of a few such
//! leads (RULES.md D4032), or else by their high bits. The octets of any
//! other word are judged one at a time, so a word marked wrongly costs a
//! few tests and never a character missed.

use super::Inst;
use crate::error::Result;
use crate::regex::class::{AFTER_SURROGATES, BEFORE_SURROGATES, CharSet, LAST};
use crate::regex::text::{Lines, PAST_ASCII, Text};

/// The characters a loop that takes the rest of a text stops at, those its
/// set leaves out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::regex) struct Stops {
    /// A bit of each character of ASCII the set leaves out.
    ascii: u128,
    /// A bit of each octet past ASCII that begins a character, less
    /// `PAST_ASCII`, of which some character the set leaves out may begin
    /// with it. A character that begins with another needs no decoding.
    leads: u128,
    /// \[DESIGN\] (RULES.md D4031) The least character of ASCII the set
    /// leaves out and the one past the greatest, the bounds a word's octets
    /// are tested within at once. Both are 0 if it leaves out none.
    bounds: (u8, u8),
    /// \[DESIGN\] (RULES.md D4032) Each lead the set may leave out a
    /// character of, set in every octet of a word, if it has at most
    /// `FEW_LEADS`. None if it has more, and then any octet past ASCII
    /// marks a word.
    lead_words: Option<Vec<u64>>,
    /// The loop's set.
    set: CharSet,
}

/// Each octet of a word 1.
const ONES: u64 = u64::from_le_bytes([1; 8]);

/// Each octet of a word its high bit.
const HIGHS: u64 = u64::from_le_bytes([0x80; 8]);

/// Each octet of a word its seven low bits.
const LOWS: u64 = u64::from_le_bytes([0x7F; 8]);

/// The octets of a word.
const WORD: usize = 8;

/// The greatest character of ASCII.
const ASCII_LAST: u8 = 0x7F;

/// \[DESIGN\] (RULES.md D4031) The first octet that begins a character
/// of two octets or more in UTF-8 (RFC 3629 §4). 0xC0 and 0xC1 would
/// begin one of ASCII written long, which UTF-8 never holds, so neither
/// is a lead.
const FIRST_LEAD: u32 = 0xC2;

/// The last octet that begins a character in UTF-8. Those past it would
/// begin one past the last code point.
const LAST_LEAD: u32 = 0xF4;

/// \[DESIGN\] (RULES.md D4032) The most leads a word is tested for one
/// by one. Each test is four operations on the word, and a word judged an
/// octet at a time costs a load, a test and a branch for each of its
/// eight. Past four leads the tests cost about what judging the word
/// does, so a word that holds any octet past ASCII is judged instead.
const FEW_LEADS: usize = 4;

impl Stops {
    /// The characters the loop of `set` stops at. A surrogate is no
    /// character a text holds, so none is one it stops at, and the octet
    /// that would begin one in UTF-8 marks no word (RULES.md D4031). Nor
    /// does an octet that begins no character in UTF-8 (`FIRST_LEAD`).
    pub(in crate::regex) fn of(set: &CharSet) -> Stops {
        let left = CharSet::of(vec![(0, BEFORE_SURROGATES), (AFTER_SURROGATES, LAST)]).minus(set);
        let held = |first: u32, last: u32| left.ranges().iter().any(|&(f, l)| f <= last && first <= l);
        let ascii = (0..128_u32).filter(|&c| held(c, c)).fold(0_u128, |bits, c| bits | 1_u128.checked_shl(c).unwrap_or(0));
        let leads = (FIRST_LEAD..=LAST_LEAD)
            .filter(|&lead| lead_range(lead).is_some_and(|(first, last)| held(first, last)))
            .fold(0_u128, |bits, lead| bits | 1_u128.checked_shl(lead.saturating_sub(0x80)).unwrap_or(0));
        let each: Vec<u64> = (FIRST_LEAD..=LAST_LEAD)
            .filter(|&lead| leads & 1_u128.checked_shl(lead.saturating_sub(0x80)).unwrap_or(0) != 0)
            .map(|lead| ONES.wrapping_mul(u64::from(lead)))
            .collect();
        let lead_words = (each.len() <= FEW_LEADS).then_some(each);
        Stops { ascii, leads, bounds: bounds(ascii), lead_words, set: set.clone() }
    }

    /// Whether a character of `text` from `from` to `to` is one the loop
    /// stops at.
    pub(in crate::regex) fn met<T: Text + ?Sized>(&self, text: &T, from: usize, to: usize) -> Result<bool> {
        Ok(self.first(text, from, to)? < to)
    }

    /// \[DESIGN\] (RULES.md D3651, D3850, D4031) Where the first
    /// character of `text` from `from` to `to` is that the loop stops at,
    /// `to` if none is. Its octets are read a word at a time, and a word
    /// judged an octet at a time only if it may hold one (`may_stop`).
    pub(in crate::regex) fn first<T: Text + ?Sized>(&self, text: &T, from: usize, to: usize) -> Result<usize> {
        let Some(octets) = text.octets() else { return self.first_in_characters(text, from, to) };
        let (words, tail) = octets.get(from..to).unwrap_or_default().as_chunks::<WORD>();
        for (w, word) in words.iter().enumerate() {
            if self.may_stop(u64::from_le_bytes(*word)) {
                let start = from.saturating_add(w.saturating_mul(WORD));
                if let Some(at) = self.first_of(text, start, word)? {
                    return Ok(at);
                }
            }
        }
        let start = from.saturating_add(words.len().saturating_mul(WORD));
        Ok(self.first_of(text, start, tail)?.unwrap_or(to))
    }

    /// \[DESIGN\] (RULES.md D4031, D4032) Whether an octet of `word` may
    /// begin a character the loop stops at. One does if it is of ASCII
    /// within `bounds`, by Anderson's test for a byte between two values,
    /// or a lead the set may leave out a character of, by his test for a
    /// byte equal to a value (`lead_words`). The first test takes each
    /// octet's seven low bits apart, so no borrow crosses from one octet to
    /// the next and an octet is marked only of itself.
    fn may_stop(&self, word: u64) -> bool {
        let (least, past) = self.bounds;
        let low = word & LOWS;
        let below = ONES.wrapping_mul(u64::from(ASCII_LAST.saturating_add(past))).wrapping_sub(low);
        let above = low.wrapping_add(ONES.wrapping_mul(u64::from(PAST_ASCII.saturating_sub(least))));
        let within = below & above & !word & HIGHS;
        let beyond = match &self.lead_words {
            Some(leads) => leads.iter().fold(0, |marked, &lead| marked | has_zero(word ^ lead)),
            None => word & HIGHS,
        };
        (within | beyond) != 0
    }

    /// Where the first of `octets`, from position `start` of `text`, is
    /// that begins a character the loop stops at, judged an octet at a
    /// time; none if none is.
    fn first_of<T: Text + ?Sized>(&self, text: &T, start: usize, octets: &[u8]) -> Result<Option<usize>> {
        for (n, &octet) in octets.iter().enumerate() {
            let at = start.saturating_add(n);
            let bit = 1_u128.checked_shl(u32::from(octet & ASCII_LAST)).unwrap_or(0);
            let stops = if octet < PAST_ASCII {
                self.ascii & bit != 0
            } else if self.leads & bit != 0 {
                text.at(at)?.is_some_and(|c| !self.set.contains(c))
            } else {
                false
            };
            if stops {
                return Ok(Some(at));
            }
        }
        Ok(None)
    }

    /// `first` of a text read one character at a time.
    fn first_in_characters<T: Text + ?Sized>(&self, text: &T, from: usize, to: usize) -> Result<usize> {
        let mut at = from;
        while at < to {
            let Some(c) = text.at(at)? else { return Ok(to) };
            if !self.set.contains(c) {
                return Ok(at);
            }
            at = text.after(at);
        }
        Ok(to)
    }
}

/// \[DESIGN\] (RULES.md D4031) The least of the characters of ASCII
/// whose bits `ascii` holds and the one past the greatest, both 0 if it
/// holds none.
fn bounds(ascii: u128) -> (u8, u8) {
    if ascii == 0 {
        return (0, 0);
    }
    let least = u8::try_from(ascii.trailing_zeros()).unwrap_or(0);
    let past = u8::try_from(u128::BITS.saturating_sub(ascii.leading_zeros())).unwrap_or(PAST_ASCII);
    (least, past)
}

/// \[DESIGN\] (RULES.md D4032) The high bit of each octet of `word` if
/// one of them is zero, else 0, by Mycroft's test in Anderson's "Bit
/// Twiddling Hacks". A borrow runs past an octet only from one that is
/// zero, so the word has a zero octet if and only if the result is not 0,
/// though which octets it marks past the first zero may be wrong. So it
/// tells only whether a word is to be judged.
fn has_zero(word: u64) -> u64 {
    word.wrapping_sub(ONES) & !word & HIGHS
}

/// The code points a character whose first octet in UTF-8 is `lead` may
/// have, if it begins one of two, three or four octets. \[DESIGN\]
/// (RULES.md D4031) A character of each length is past every one the
/// shorter lengths hold (RFC 3629 §3), so 0xE0 begins none below U+0800
/// and 0xF0 none below U+10000, and 0xC0 and 0xC1 begin none.
fn lead_range(lead: u32) -> Option<(u32, u32)> {
    let (bits, shift, shortest) = match lead {
        0xC0..=0xDF => (lead & 0x1F, 6, 0x80),
        0xE0..=0xEF => (lead & 0x0F, 12, 0x800),
        0xF0..=0xF7 => (lead & 0x07, 18, 0x1_0000),
        _ => return None,
    };
    let first = bits.checked_shl(shift)?;
    let (low, high) = (first.max(shortest), first.saturating_add(1_u32.checked_shl(shift)?.saturating_sub(1)));
    (low <= high).then_some((low, high))
}

/// The loop of `insts` that takes the rest of a text, if they have one.
/// It is given as its first instruction and the one after it, which the
/// string's end leads to, and the characters it stops at, none if it
/// takes every one.
pub(super) fn rest(insts: &[Inst]) -> Option<((usize, usize), Option<Stops>)> {
    let end = insts.iter().position(|inst| *inst == Inst::LineEnd(Lines::Whole))?;
    let straight = |inst: &Inst| matches!(inst, Inst::Save(_) | Inst::Match);
    if !insts.get(end.checked_add(1)?..)?.iter().all(straight) {
        return None;
    }
    let saves = insts.get(..end)?.iter().rev().take_while(|inst| matches!(inst, Inst::Save(_))).count();
    let after = end.checked_sub(saves)?;
    let Inst::Jump(first) = insts.get(after.checked_sub(1)?)? else { return None };
    let body = insts.get(first.checked_add(1)?..after.checked_sub(1)?)?;
    if insts.get(*first) != Some(&Inst::Split(first.saturating_add(1), after)) {
        return None;
    }
    match one_character(body, first.saturating_add(1))? {
        Loop::Every => Some(((*first, after), None)),
        Loop::Of(stops) => Some(((*first, after), Some(stops))),
    }
}

/// What a loop of one character takes.
enum Loop {
    /// Every character.
    Every,
    /// The characters of a set, stopping at the others.
    Of(Stops),
}

/// What `body`, a loop's instructions from `at`, between its fork and its
/// jump back, takes, if they match one character. They are CRLF or else
/// any character but a CR before an LF, or a character of a set.
fn one_character(body: &[Inst], at: usize) -> Option<Loop> {
    match body {
        [Inst::LoopEnter(_), Inst::Set(set), Inst::LoopCheck(_)] => {
            Some(if *set == CharSet::every() { Loop::Every } else { Loop::Of(Stops::of(set)) })
        }
        [
            Inst::LoopEnter(_),
            Inst::Split(crlf, single),
            Inst::Char('\r'),
            Inst::Char('\n'),
            Inst::Jump(check),
            Inst::AnyButCrlf,
            Inst::LoopCheck(_),
        ] => ((*crlf, *single, *check) == (at.saturating_add(2), at.saturating_add(5), at.saturating_add(6))).then_some(Loop::Every),
        _ => None,
    }
}

// Unit tests of the scan of a word at a time against one of a character
// at a time (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
