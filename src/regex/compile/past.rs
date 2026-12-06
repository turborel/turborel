//! \[DESIGN\] (RULES.md D1345, D3650) The classes a program reads the
//! characters past ASCII in. Two characters are of one class if every
//! instruction that matches a character by what it is matches both or
//! neither, so the matchers may read the class in place of the character.
//! The code points past ASCII are cut at each bound of each such
//! instruction's set, and the pieces that every instruction holds alike
//! are one class. `[^/]` and the wildcard of the flag `s` hold every
//! character past ASCII and a character of ASCII none, so a program of
//! those reads them all as one class. The wildcard without the flag
//! leaves out the newlines past ASCII, so a program of it reads two, the
//! newlines and the rest.
//!
//! The automaton keeps a state's step of each class once, as it keeps one
//! of each character of ASCII, and a matcher that goes back tests a
//! character by its class's mark in the instruction. A program of one
//! class needs no character decoded to know its class. These are the
//! automaton's classes of the input it cannot tell apart (Cox, "Regular
//! Expression Matching in the Wild", 2010, where the bytes a program
//! treats alike share a step). A program of more cuts than `MOST_CUTS`,
//! of more classes than `MOST`, or with a back-reference, which may match
//! any character, has no classes and reads each such character alone.

use super::Inst;
use super::runs::taken_by;
use crate::regex::class::{AFTER_SURROGATES, BEFORE_SURROGATES, LAST};

/// The first character past ASCII.
const FIRST_PAST: u32 = 0x80;

/// \[DESIGN\] (RULES.md D3650, D3938) The most classes past ASCII a
/// program reads in, a bit each in an instruction's mark, a `u8`
/// (`Past::holds`), so the bits of the mark and no tuning. They are also
/// the most steps past ASCII an automaton's state keeps beside ASCII's.
/// Eight hold the wildcard, the negated sets of ASCII and a few characters
/// or ranges past ASCII besides, while a state's steps grow by a
/// twentieth.
pub(in crate::regex) const MOST: usize = 8;

/// \[DESIGN\] (RULES.md D3650, D3938) The most cuts of the code points
/// past ASCII before they are put in classes. A class is found by a binary
/// search of the cuts, which replaces a search of its set by each
/// instruction that reads the character. Swept on a loop of a set of 4 to
/// 128 ranges past ASCII, 8 to 256 cuts, over texts of its characters, in
/// runs ordered A B B A, the classes ran faster than reading each
/// character alone at every count, with no crossover. So the bound is the
/// most swept, 256 cuts, a kilobyte that stays in the nearest cache. A
/// program of more, as one of a category of letters, reads each character
/// alone.
const MOST_CUTS: usize = 256;

/// The classes of the characters past ASCII a program reads in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::regex) struct Past {
    /// The first code point of each piece after the first, in order. The
    /// first piece begins at `FIRST_PAST`.
    cuts: Vec<u32>,
    /// The class of each piece.
    classes: Vec<u8>,
    /// Of each instruction, the classes it matches, a bit each.
    holds: Vec<u8>,
    /// How many classes there are.
    count: usize,
}

impl Past {
    /// Whether every character past ASCII is of one class, so none need
    /// be decoded to be read.
    #[inline]
    pub(in crate::regex) fn one(&self) -> bool {
        self.count <= 1
    }

    /// The class of `code`, a code point past ASCII.
    #[inline]
    pub(in crate::regex) fn class(&self, code: u32) -> usize {
        let piece = self.cuts.partition_point(|&cut| cut <= code);
        usize::from(self.classes.get(piece).copied().unwrap_or(0))
    }

    /// Whether instruction `pc` matches the characters of `class`.
    #[inline]
    pub(in crate::regex) fn holds(&self, pc: usize, class: usize) -> bool {
        let mark = u32::try_from(class).ok().and_then(|class| 1_u8.checked_shl(class)).unwrap_or(0);
        self.holds.get(pc).is_some_and(|holds| holds & mark != 0)
    }

    /// How many classes there are.
    #[cfg(test)]
    pub(in crate::regex) fn count(&self) -> usize {
        self.count
    }
}

/// The classes `insts` read the characters past ASCII in, as the module
/// says, or none.
pub(super) fn past(insts: &[Inst]) -> Option<Past> {
    let sets = insts.iter().map(taken).collect::<Option<Vec<_>>>()?;
    let mut cuts: Vec<u32> = Vec::new();
    for &(first, last) in sets.iter().flatten() {
        cuts.extend([first, last.saturating_add(1)].into_iter().filter(|&cut| cut > FIRST_PAST && cut <= LAST));
    }
    cuts.sort_unstable();
    cuts.dedup();
    if cuts.len() > MOST_CUTS {
        return None;
    }
    // Each piece's mark, whether each instruction holds its first code point.
    let starts = std::iter::once(FIRST_PAST).chain(cuts.iter().copied());
    let marks: Vec<Vec<bool>> = starts.map(|start| sets.iter().map(|ranges| holds(ranges, start)).collect()).collect();
    let mut kinds: Vec<&Vec<bool>> = Vec::new();
    let mut classes = Vec::with_capacity(marks.len());
    for mark in &marks {
        let class = kinds.iter().position(|kind| *kind == mark).unwrap_or_else(|| {
            kinds.push(mark);
            kinds.len().saturating_sub(1)
        });
        classes.push(u8::try_from(class).ok()?);
    }
    if kinds.len() > MOST {
        return None;
    }
    let holds = (0..insts.len()).map(|pc| marked(&kinds, pc)).collect();
    Some(Past { cuts, classes, holds, count: kinds.len() })
}

/// The mark of instruction `pc`, a bit of each of the classes `kinds`
/// that it holds.
fn marked(kinds: &[&Vec<bool>], pc: usize) -> u8 {
    let held = kinds.iter().enumerate().filter(|(_, kind)| kind.get(pc) == Some(&true));
    held.fold(0_u8, |bits, (class, _)| bits | u32::try_from(class).ok().and_then(|class| 1_u8.checked_shl(class)).unwrap_or(0))
}

/// The code points past ASCII `inst` matches, as ranges, the wildcard of
/// the flag `s` all of them, and no range of an instruction that matches
/// no character; none at all of a back-reference, which may match any.
fn taken(inst: &Inst) -> Option<Vec<(u32, u32)>> {
    match inst {
        Inst::AnyButCrlf => Some(vec![(FIRST_PAST, LAST)]),
        Inst::BackRef(_) => None,
        Inst::Char(_)
        | Inst::Set(_)
        | Inst::LineStart(_)
        | Inst::LineEnd(_)
        | Inst::Split(..)
        | Inst::Jump(_)
        | Inst::Save(_)
        | Inst::LoopEnter(_)
        | Inst::LoopCheck(_)
        | Inst::Match => Some(taken_by(inst).map(|set| set.ranges().to_vec()).unwrap_or_default()),
    }
}

/// Whether `ranges` hold the piece that begins at `start`. A piece that
/// begins among the surrogates, which are no characters, is held as the
/// first character after them is, the first of it a text may hold.
fn holds(ranges: &[(u32, u32)], start: u32) -> bool {
    let code = if (BEFORE_SURROGATES.saturating_add(1)..AFTER_SURROGATES).contains(&start) { AFTER_SURROGATES } else { start };
    ranges.iter().any(|&(first, last)| first <= code && code <= last)
}

// Unit tests of the classes a program reads in, and of what the matchers
// find of the characters past ASCII (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
