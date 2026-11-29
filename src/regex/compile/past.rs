//! \[DESIGN\] (RULES.md D1345) Whether a program tells the characters past
//! ASCII apart. It does not if each instruction that matches a character
//! by what it is matches every one of them or none. `[^/]` and the wildcard
//! of the flag `s` hold them all, and a character of ASCII holds
//! none. A class of letters past ASCII, any one character past ASCII,
//! and the wildcard without the flag, which leaves out the newlines past
//! ASCII, tell them apart.
//!
//! A program that does not reads every character past ASCII alike, so
//! they are one class of input. The automaton keeps a state's step of
//! them all once, as it keeps one of each character of ASCII, and a
//! matcher that goes back tests one by its instruction alone, decoding
//! none. That is the automaton's classes of the input it cannot tell
//! apart, here of the characters past ASCII. In Cox, "Regular Expression
//! Matching in the Wild", 2010, the bytes a program treats alike share a
//! step.

use super::Inst;
use crate::regex::class::CharSet;

/// The first character past ASCII.
const FIRST_PAST: u32 = 0x80;

/// The last character before the surrogates, which are no characters.
const BEFORE_SURROGATES: u32 = 0xD7FF;

/// The first character after them.
const AFTER_SURROGATES: u32 = 0xE000;

/// Of each instruction of `insts`, whether it matches every character
/// past ASCII, if each that matches a character by what it is matches
/// all of them or none; none if one matches some of them alone.
pub(super) fn past(insts: &[Inst]) -> Option<Vec<bool>> {
    insts.iter().map(every).collect()
}

/// Of `inst`, whether it matches every character past ASCII. It is
/// false of one that matches none, or no character by what it is, and
/// none of one that matches some of them alone or what a group
/// captured, which may be any.
fn every(inst: &Inst) -> Option<bool> {
    match inst {
        Inst::Char(c) => c.is_ascii().then_some(false),
        Inst::Set(set) => of_set(set),
        // Any character but a CR before an LF.
        Inst::AnyButCrlf => Some(true),
        Inst::BackRef(_) => None,
        Inst::LineStart(_)
        | Inst::LineEnd(_)
        | Inst::Split(..)
        | Inst::Jump(_)
        | Inst::Save(_)
        | Inst::LoopEnter(_)
        | Inst::LoopCheck(_)
        | Inst::Match => Some(false),
    }
}

/// Whether `set` holds every character past ASCII, false if it holds
/// none of them, and none if it holds some alone.
fn of_set(set: &CharSet) -> Option<bool> {
    let past = CharSet::of(vec![(FIRST_PAST, BEFORE_SURROGATES), (AFTER_SURROGATES, u32::from(char::MAX))]);
    if past.apart(set) {
        return Some(false);
    }
    past.minus(set).ranges().is_empty().then_some(true)
}

// Unit tests of which programs tell the characters past ASCII apart, and
// of what the matchers find of them (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
