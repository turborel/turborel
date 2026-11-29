//! XQuery regular expressions [ISO/IEC 9075-2:2023 §9.28; XQuery and XPath
//! Functions and Operators 3.1 (F&O 3.1) §5.6; XML Schema 1.1 Part 2 (XSD
//! 1.1 Part 2) Appendix G], which LIKE_REGEX matches, by a matcher of our
//! own (RULES.md D3, D61).
//!
//! A pattern is read under its flags (`regex/flags.rs`, `regex/parse.rs`,
//! `regex/class_expr.rs`) and compiled to a program (`regex/compile.rs`).
//! A program with no back-reference runs in time linear in the string, on
//! `regex/bounded.rs` if the string is short enough and else on
//! `regex/pike.rs`; one with a back-reference on `regex/backtrack.rs`,
//! which counts its steps. Searches of one expression over text after
//! text go through a searcher (`regex/searcher.rs`), which keeps what a
//! search uses again and an automaton of where matches end
//! (`regex/dfa.rs`, RULES.md D1188). All read a text by position (`regex/text.rs`),
//! a string's characters or a character large object's read a chunk at a
//! time (`regex/lob_text.rs`), so what a search holds is bounded whatever
//! the text's length. Character classes come from Unicode 13.0's General
//! Categories, blocks and case mappings (`regex/unicode.rs`).
//!
//! The `<similar predicate>`'s patterns are read into the same tree and
//! matched by the same matchers (`regex/similar.rs`, RULES.md D1446).
//!
//! [§9.28 GR9a] The standard's changes to F&O are kept: `^`, `$` and `.`
//! know UTS #18 RL1.6's newlines, LF, VT, FF, CR, NEL, LINE SEPARATOR,
//! PARAGRAPH SEPARATOR and CRLF; `\s` matches a space, a tab or a newline
//! sequence, and `\S` any one character `\s` does not. Matching takes no
//! account of collations [F&O 3.1 §5.6.3].
//!
//! XQuery 1.0's functions read a pattern as [XQueryFO §7.6.1] defines it
//! (`Regex::xquery`): a newline is a line feed alone, for `.`, `^` and
//! `$`; `\s` is XML Schema's four white space characters; there is no
//! `(?:` and no flag `q`.

mod backtrack;
mod bounded;
pub(crate) mod class;
mod class_expr;
mod compile;
mod dfa;
mod flags;
mod lob_text;
mod onepass;
mod parse;
mod pike;
mod replace;
mod similar;
mod text;
pub(crate) mod unicode;

use compile::{Inst, Program, compile};
use flags::{Flag, Flags};
use parse::{parse, parse_schema};
use unicode::Table;

pub(crate) use unicode::general_category;

pub use lob_text::LobText;
pub(crate) use replace::zero_length;
pub use replace::{Emit, Replacement};
pub use similar::Similar;
pub use text::{Ascii, Text, Utf8, Window, first_past_ascii};

use crate::error::{Code, Result, SqlError, SqlState, fail_with};

/// The error of a pattern that is no XQuery regular expression, `why`
/// [§9.28 GR4].
fn invalid(why: &str) -> SqlError {
    SqlError::new(Code::Data, format!("[ISO/IEC 9075-2:2023 §9.28 GR4] the pattern is not an XQuery regular expression: {why}"))
        .with_state(SqlState::INVALID_XQUERY_REGULAR_EXPRESSION)
}

/// The error of a pattern beyond turborel's limits, `why` (RULES.md D18).
fn beyond(why: &str) -> SqlError {
    SqlError::new(Code::Unsupported, format!("[DESIGN] the regular expression is beyond turborel's limits: {why}"))
}

/// A regular expression compiled.
#[derive(Debug, Clone)]
pub struct Regex {
    program: Program,
    groups: usize,
    back_references: bool,
    caseless: bool,
    literal: bool,
    /// What its instructions read (`matches_alone`).
    reads: Reads,
    table: Table,
    /// What its searchers left for the next (RULES.md D1292).
    left: searcher::Leavings,
}

/// The matcher a search runs on (`Regex::matcher`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Matcher {
    /// `regex/backtrack.rs`, of a program with a back-reference.
    Backtrack,
    /// `regex/bounded.rs`, of this many positions.
    Bounded(usize),
    /// `regex/pike.rs`.
    Pike,
}

/// A match, as where it and each group of it begins and ends, in
/// positions of the text searched (`Text`), its end excluded. One with
/// no span is what a search fills (`Searcher::find_into`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Captures {
    spans: Vec<Option<(usize, usize)>>,
}

impl Captures {
    /// Where group `group` begins and ends, the whole match group 0; none
    /// if it matched nothing in this match [§9.28 GR10].
    pub fn get(&self, group: usize) -> Option<(usize, usize)> {
        self.spans.get(group).copied().flatten()
    }
}

/// Where each group of a match begins and ends, the whole match group 0,
/// none of a group that matched nothing in it [§9.28 GR10]: of a match
/// copied out (`Captures`) or read where the matcher left it (`Kept`).
pub trait Groups {
    /// Where group `group` begins and ends.
    fn group(&self, group: usize) -> Option<(usize, usize)>;
}

impl Groups for Captures {
    fn group(&self, group: usize) -> Option<(usize, usize)> {
        self.get(group)
    }
}

/// \[DESIGN\] (RULES.md D1347) The match a searcher's last search found,
/// read in the slots its matcher left it in, a pair of them a group,
/// nothing copied (`Searcher::kept`).
#[derive(Debug, Clone, Copy)]
pub struct Kept<'k>(&'k [Option<usize>]);

impl Groups for Kept<'_> {
    fn group(&self, group: usize) -> Option<(usize, usize)> {
        let at = group.checked_mul(2)?;
        let (Some(&Some(start)), Some(&Some(end))) = (self.0.get(at), self.0.get(at.checked_add(1)?)) else { return None };
        Some((start, end))
    }
}

impl Regex {
    /// `pattern` compiled under the `<XQuery option flag>` `flag`.
    ///
    /// # Errors
    ///
    /// SQLSTATE 2201S if `pattern` is no XQuery regular expression
    /// \[GR4\], else 2201T if `flag` is no XQuery option flag \[GR5\];
    /// SQLCODE -900 past `MAX_INSTRUCTIONS`, or groups nested too deep.
    pub fn new(pattern: &str, flag: &str) -> Result<Regex> {
        Regex::compiled(pattern, flag, false)
    }

    /// `pattern` compiled under `flag` as XQuery 1.0 reads them [XQueryFO
    /// §7.6.1, §7.6.1.1], what fn:matches, fn:replace and fn:tokenize
    /// match: a newline is a line feed alone, `.` matching any other
    /// character, `^` and `$` of each line after and before one; `\s` is
    /// XML Schema's four white space characters; there is no `(?:`; the
    /// flags are `s`, `m`, `i` and `x`.
    ///
    /// # Errors
    ///
    /// As `new`; 2201T of the flag `q` too.
    pub fn xquery(pattern: &str, flag: &str) -> Result<Regex> {
        let regex = Regex::compiled(pattern, flag, true)?;
        if regex.literal {
            return fail_with(
                Code::Data,
                SqlState::INVALID_XQUERY_OPTION_FLAG,
                format!("[XQueryFO §7.6.1.1] '{flag}' is not a flag of XQuery 1.0: 'q' is none of s, m, i and x"),
            );
        }
        Ok(regex)
    }

    /// `pattern` compiled under `flag`, as XQuery 1.0 reads it if
    /// `line_feeds`.
    fn compiled(pattern: &str, flag: &str, line_feeds: bool) -> Result<Regex> {
        let table = Table::read()?;
        let flags = match Flags::of(flag) {
            Ok(flags) => flags,
            Err(e) => {
                // [GR4] before [GR5]: a pattern no expression is that first.
                parse(pattern, Flags::default(), &table, line_feeds)?;
                return Err(e);
            }
        };
        let parsed = parse(pattern, flags, &table, line_feeds)?;
        let program = compile(&parsed, flags)?;
        Ok(Regex {
            reads: Reads::of(&program),
            program,
            groups: parsed.groups,
            back_references: parsed.back_references,
            caseless: flags.has(Flag::Caseless),
            literal: flags.has(Flag::Literal),
            table,
            left: searcher::Leavings::default(),
        })
    }

    /// `pattern` compiled as the value of an XML Schema `pattern` facet
    /// [Schema2 §4.3.4, Appendix F]: `is_match` is then true of a string
    /// the whole of which it matches [Schema2 §4.3.4.4], as no `^` or `$`
    /// anchors it there.
    ///
    /// # Errors
    ///
    /// SQLSTATE 2201S if `pattern` is no regular expression of XML Schema;
    /// SQLCODE -900 past `MAX_INSTRUCTIONS`, or groups nested too deep.
    pub fn schema(pattern: &str) -> Result<Regex> {
        let table = Table::read()?;
        let parsed = parse_schema(pattern, &table)?;
        let program = compile(&parsed, Flags::default())?;
        let reads = Reads::of(&program);
        let left = searcher::Leavings::default();
        Ok(Regex { program, groups: parsed.groups, back_references: false, caseless: false, literal: false, reads, table, left })
    }

    /// How many groups capture [§9.28 GR8].
    pub fn groups(&self) -> usize {
        self.groups
    }

    /// Whether `text`, or some substring of it, matches [F&O 3.1 §5.6.3].
    ///
    /// # Errors
    ///
    /// SQLCODE -900 if a search with back-references passes `MAX_STEPS`.
    pub fn is_match(&self, text: &str) -> Result<bool> {
        self.once().is_match(text)
    }

    /// Whether `text`, or some substring of it, matches [F&O 3.1 §5.6.3].
    ///
    /// # Errors
    ///
    /// SQLCODE -900 if a search with back-references passes `MAX_STEPS`;
    /// as reading `text` fails.
    pub fn is_match_in<T: Text + ?Sized>(&self, text: &T) -> Result<bool> {
        self.once().is_match_in(text)
    }

    /// The first match in `text` beginning at character `from` or after,
    /// characters from 0, `^` still the string's start.
    ///
    /// # Errors
    ///
    /// SQLCODE -900 if a search with back-references passes `MAX_STEPS`.
    pub fn find_at(&self, text: &[char], from: usize) -> Result<Option<Captures>> {
        self.find_in(text, from)
    }

    /// The first match in `text` beginning at character `from` or after,
    /// as `find_at`.
    ///
    /// # Errors
    ///
    /// SQLCODE -900 if a search with back-references passes `MAX_STEPS`;
    /// as reading `text` fails.
    pub fn find_in<T: Text + ?Sized>(&self, text: &T, from: usize) -> Result<Option<Captures>> {
        self.once().find_in(text, from)
    }

    /// [§9.28 GR11] The match vectors of `text` from character `from`, at
    /// most `most`: each the first match beginning after the one before
    /// it begins, and not before it ends.
    ///
    /// # Errors
    ///
    /// SQLCODE -900 if a search with back-references passes `MAX_STEPS`.
    pub fn list(&self, text: &[char], from: usize, most: usize) -> Result<Vec<Captures>> {
        let mut found = Vec::new();
        self.each(text, from, most, |next| {
            found.push(next);
            Ok(true)
        })?;
        Ok(found)
    }

    /// [§9.28 GR11] Gives `f` the match vectors of `text` from character
    /// `from`, at most `most`, as `list` finds them, one at a time and
    /// none kept, until it returns false.
    ///
    /// # Errors
    ///
    /// SQLCODE -900 if a search with back-references passes `MAX_STEPS`;
    /// as reading `text` fails, or `f` does.
    pub fn each<T, F>(&self, text: &T, from: usize, most: usize, f: F) -> Result<()>
    where
        T: Text + ?Sized,
        F: FnMut(Captures) -> Result<bool>,
    {
        self.once().each(text, from, most, f)
    }

    /// [§9.28 GR11] The match vector `n` of `text` from character `from`,
    /// from 1, as `list` finds them; none if there are fewer.
    ///
    /// # Errors
    ///
    /// As `each`.
    pub fn nth_in<T: Text + ?Sized>(&self, text: &T, from: usize, n: usize) -> Result<Option<Captures>> {
        self.once().nth_in(text, from, n)
    }

    /// [§9.28 GR11] How many match vectors `text` has from character
    /// `from`, as `list` finds them.
    ///
    /// # Errors
    ///
    /// As `each`.
    pub fn count_in<T: Text + ?Sized>(&self, text: &T, from: usize) -> Result<usize> {
        let mut seen = 0_usize;
        self.each(text, from, usize::MAX, |_| {
            seen = seen.saturating_add(1);
            Ok(true)
        })?;
        Ok(seen)
    }

    /// \[DESIGN\] (RULES.md D1188) Whether a match found at characters
    /// `start` to `end` of a text of `len` is, with the same groups, the
    /// one match of those characters searched as a string of their own,
    /// as fn:replace searches them [ISO/IEC 9075-2:2023 §9.29]: if they
    /// are the whole text, which is that string; or if no instruction
    /// reads beside the character it matches, no `^`, no `$`, no wildcard
    /// of the flag `s` that looks for an LF after a CR and no
    /// back-reference, since the way that matched then reads the same
    /// characters in both, and so does every way preferred to it, which
    /// failed. The string has no match after it, as one of no characters
    /// at its end would be one of the zero-length string, which
    /// `replacement` refuses.
    pub fn matches_alone(&self, len: usize, (start, end): (usize, usize)) -> bool {
        (start == 0 && end == len) || self.reads == Reads::Characters
    }

    /// \[DESIGN\] (RULES.md D61, D1188) Which matcher searches a text from
    /// `from` that reads no character at `end` or after: of a
    /// back-reference, the one that counts its steps, as no other matches
    /// one; else the one that marks each instruction at each position, if
    /// its marks are few enough; else the one of threads.
    fn matcher(&self, end: usize, from: usize) -> Matcher {
        if self.back_references {
            return Matcher::Backtrack;
        }
        bounded::positions(&self.program, end, from).map_or(Matcher::Pike, Matcher::Bounded)
    }

    /// \[DESIGN\] (RULES.md D1188) Searches of it over text after text,
    /// which keep its automaton between them (`regex/dfa.rs`), if it has
    /// one: what a call over a vector of texts searches each with. It
    /// takes up what a searcher done before it left (RULES.md D1292), and
    /// leaves what it keeps in its turn.
    pub fn searcher(&self) -> Searcher<'_> {
        let left = self.left.take().unwrap_or_else(|| {
            let automaton = !self.back_references && dfa::fits(&self.program);
            searcher::Left { dfa: automaton.then(dfa::Dfa::default), found: searcher::Found::default(), kept: bounded::Scratch::default() }
        });
        Searcher { regex: self, dfa: left.dfa, found: left.found, kept: left.kept, lasting: true }
    }

    /// Searches of it over one text, which would make an automaton only
    /// to drop it, so make none, and take up and leave nothing.
    pub fn once(&self) -> Searcher<'_> {
        Searcher { regex: self, dfa: None, found: searcher::Found::default(), kept: bounded::Scratch::default(), lasting: false }
    }
}

/// What a program's instructions read of a text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reads {
    /// Each the character it matches, and nothing else.
    Characters,
    /// One at least beside the character it matches: an assertion, the
    /// wildcard that looks for an LF after a CR, or a back-reference.
    Beside,
}

impl Reads {
    /// What `program`'s instructions read.
    fn of(program: &Program) -> Reads {
        let beside = program.insts.iter().any(|inst| match inst {
            Inst::LineStart(_) | Inst::LineEnd(_) | Inst::AnyButCrlf | Inst::BackRef(_) => true,
            Inst::Char(_)
            | Inst::Set(_)
            | Inst::Split(..)
            | Inst::Jump(_)
            | Inst::Save(_)
            | Inst::LoopEnter(_)
            | Inst::LoopCheck(_)
            | Inst::Match => false,
        });
        if beside { Reads::Beside } else { Reads::Characters }
    }
}

mod searcher;
pub use searcher::Searcher;

#[cfg(test)]
mod tests;
