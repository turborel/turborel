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
//! D3850).

use super::Inst;
use crate::error::Result;
use crate::regex::class::CharSet;
use crate::regex::text::{Lines, PAST_ASCII, Text};

/// The characters a loop that takes the rest of a text stops at, those its
/// set leaves out.
#[derive(Debug, Clone)]
pub(in crate::regex) struct Stops {
    /// A bit of each character of ASCII the set leaves out.
    ascii: u128,
    /// A bit of each octet past ASCII that begins a character, less
    /// `PAST_ASCII`, of which some character the set leaves out may begin
    /// with it. A character that begins with another needs no decoding.
    leads: u128,
    /// The loop's set.
    set: CharSet,
}

impl Stops {
    /// The characters the loop of `set` stops at.
    fn of(set: &CharSet) -> Stops {
        let left = set.complement();
        let held = |first: u32, last: u32| left.ranges().iter().any(|&(f, l)| f <= last && first <= l);
        let ascii = (0..128_u32).filter(|&c| held(c, c)).fold(0_u128, |bits, c| bits | 1_u128.checked_shl(c).unwrap_or(0));
        let leads = (0xC0..=0xFF_u32)
            .filter(|&lead| lead_range(lead).is_some_and(|(first, last)| held(first, last)))
            .fold(0_u128, |bits, lead| bits | 1_u128.checked_shl(lead.saturating_sub(0x80)).unwrap_or(0));
        Stops { ascii, leads, set: set.clone() }
    }

    /// Whether a character of `text` from `from` to `to` is one the loop
    /// stops at.
    pub(in crate::regex) fn met<T: Text + ?Sized>(&self, text: &T, from: usize, to: usize) -> Result<bool> {
        Ok(self.first(text, from, to)? < to)
    }

    /// \[DESIGN\] (RULES.md D3651, D3850) Where the first character of
    /// `text` from `from` to `to` is that the loop stops at, `to` if none
    /// is.
    pub(in crate::regex) fn first<T: Text + ?Sized>(&self, text: &T, from: usize, to: usize) -> Result<usize> {
        let Some(octets) = text.octets() else { return self.first_in_characters(text, from, to) };
        for (at, &octet) in octets.get(from..to).unwrap_or_default().iter().enumerate() {
            let bit = 1_u128.checked_shl(u32::from(octet & 0x7F)).unwrap_or(0);
            let at = from.saturating_add(at);
            let stops = if octet < PAST_ASCII {
                self.ascii & bit != 0
            } else if self.leads & bit != 0 {
                text.at(at)?.is_some_and(|c| !self.set.contains(c))
            } else {
                false
            };
            if stops {
                return Ok(at);
            }
        }
        Ok(to)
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

/// The code points a character whose first octet in UTF-8 is `lead` may
/// have, if it begins one of two, three or four octets.
fn lead_range(lead: u32) -> Option<(u32, u32)> {
    let (bits, shift) = match lead {
        0xC0..=0xDF => (lead & 0x1F, 6),
        0xE0..=0xEF => (lead & 0x0F, 12),
        0xF0..=0xF7 => (lead & 0x07, 18),
        _ => return None,
    };
    let first = bits.checked_shl(shift)?;
    Some((first, first.saturating_add(1_u32.checked_shl(shift)?.saturating_sub(1))))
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
