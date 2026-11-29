//! [ISO/IEC 9075-2:2023 §8.6] The `<similar predicate>`'s matcher. A
//! `<similar pattern>` is read as a `<regular expression>`
//! (`similar/read.rs`) into the tree an XQuery regular expression is read
//! into, then compiled and matched as LIKE_REGEX's are (RULES.md D61,
//! D1446): no other matcher, and the same bounds on time and size.
//!
//! The predicate is true if an element of the pattern's language L(R)
//! equals the value under the predicate's collation \[GR8\], so the tree is
//! anchored at both ends of the value. A collation of PAD SPACE makes a
//! value equal to one with spaces added at its end, so under it the tree
//! ends with any number of spaces, and the value is matched with spaces
//! of its own added, as many as the pattern has places that take a space.
//! That many are enough. A shortest way through the program to its match
//! takes no instruction twice, so it reads no more spaces than there are
//! instructions that take one.

mod read;

use super::compile::{Inst, compile};
use super::flags::Flags;
use super::parse::{Node, Parsed, Quantity};
use super::text::{Text, Utf8};
use super::unicode::Table;
use super::{Reads, Regex, searcher};
use crate::error::{Code, Result, SqlError, SqlState};
use read::Reader;

/// [ISO/IEC 9075-2:2023 §4.3.2] The character a collation of PAD SPACE
/// pads the shorter of two strings with.
const SPACE: char = ' ';

/// A `<similar pattern>` compiled: the program that matches the whole of
/// a value, and how many spaces a value is matched with at its end.
#[derive(Debug, Clone)]
pub struct Similar {
    regex: Regex,
    spaces: usize,
}

impl Similar {
    /// `pattern` read with the `<escape character>` `escape`, if one is
    /// written, for a predicate whose collation pads with spaces if `pad`.
    ///
    /// # Errors
    ///
    /// SQLSTATE 22019 of an escape not one character \[GR3a\]; 2201B of a
    /// pattern no `<regular expression>` \[GR2\]; 2200C of an escape that
    /// is a character the pattern gives a meaning, written alone
    /// \[GR3b\]; 2200B of the escape `:` in a pattern of a `<regular
    /// character set identifier>` \[GR3c\]; SQLCODE -900 past
    /// `MAX_INSTRUCTIONS`, or groups nested too deep.
    pub fn new(pattern: &str, escape: Option<&str>, pad: bool) -> Result<Similar> {
        let escape = escape.map(escape_character).transpose()?;
        let read = Reader::new(pattern, escape).pattern()?;
        let mut anchored = vec![Node::Start, Node::Group(Box::new(read), None)];
        if pad {
            let spaces = Quantity { min: 0, max: None, greedy: true };
            anchored.push(Node::Repeat(Box::new(Node::Set(super::class::CharSet::single(SPACE))), spaces));
        }
        anchored.push(Node::End);
        let parsed = Parsed { node: Node::Concat(anchored), groups: 0, back_references: false, line_feeds: false };
        let program = compile(&parsed, Flags::default())?;
        // The spaces the end's loop takes are not counted: that loop takes
        // a value's own, and any added past those the pattern needs.
        let spaces = if pad { program.insts.iter().filter(|i| takes_space(i)).count().saturating_sub(1) } else { 0 };
        let regex = Regex {
            reads: Reads::of(&program),
            program,
            groups: 0,
            back_references: false,
            caseless: false,
            literal: false,
            table: Table::read()?,
            left: searcher::Leavings::default(),
        };
        Ok(Similar { regex, spaces })
    }

    /// Whether `text` is similar to the pattern \[GR8\].
    ///
    /// # Errors
    ///
    /// As `Regex::is_match`.
    pub fn is_match(&self, text: &str) -> Result<bool> {
        if self.spaces == 0 {
            return self.regex.is_match(text);
        }
        self.regex.is_match_in(&Padded { text: &Utf8::of(text), spaces: self.spaces })
    }

    /// Whether `text`, a character large object's read a chunk at a time
    /// among them, is similar to the pattern \[GR8\].
    ///
    /// # Errors
    ///
    /// As `Regex::is_match_in`.
    pub fn is_match_in<T: Text + ?Sized>(&self, text: &T) -> Result<bool> {
        if self.spaces == 0 {
            return self.regex.is_match_in(text);
        }
        self.regex.is_match_in(&Padded { text, spaces: self.spaces })
    }
}

/// Whether the instruction `inst` takes a space.
fn takes_space(inst: &Inst) -> bool {
    match inst {
        Inst::Char(c) => *c == SPACE,
        Inst::Set(set) => set.contains(SPACE),
        Inst::AnyButCrlf
        | Inst::LineStart(_)
        | Inst::LineEnd(_)
        | Inst::Split(..)
        | Inst::Jump(_)
        | Inst::Save(_)
        | Inst::BackRef(_)
        | Inst::LoopEnter(_)
        | Inst::LoopCheck(_)
        | Inst::Match => false,
    }
}

/// \[GR3a\] The `<escape character>` `escape`, of one character.
///
/// # Errors
///
/// SQLSTATE 22019 if it is not one character.
fn escape_character(escape: &str) -> Result<char> {
    let mut chars = escape.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => Ok(c),
        (Some(_), Some(_)) | (None, _) => Err(SqlError::new(
            Code::Data,
            format!("[ISO/IEC 9075-2:2023 §8.6 GR3a] the escape character of SIMILAR is one character, not '{escape}'"),
        )
        .with_state(SqlState::INVALID_ESCAPE_CHARACTER)),
    }
}

/// A text with spaces after its last character.
struct Padded<'t, T: ?Sized> {
    text: &'t T,
    spaces: usize,
}

impl<T: Text + ?Sized> Text for Padded<'_, T> {
    fn len(&self) -> usize {
        self.text.len().saturating_add(self.spaces)
    }
    fn at(&self, at: usize) -> Result<Option<char>> {
        if at < self.text.len() {
            return self.text.at(at);
        }
        Ok((at < self.len()).then_some(SPACE))
    }
    fn after(&self, at: usize) -> usize {
        if at < self.text.len() { self.text.after(at) } else { at.saturating_add(1) }
    }
    fn before(&self, at: usize) -> Option<usize> {
        if at > self.text.len() { at.checked_sub(1) } else { self.text.before(at) }
    }
}

// Unit tests: the language of each form of a pattern, the errors of the
// escape and the padding (RULES.md R-TEST-1).
#[cfg(test)]
mod tests;
