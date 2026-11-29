//! [ISO/IEC 9075-2:2023 §8.6] A `<similar pattern>` read as the Format's
//! `<regular expression>`, one method a production, under the Syntax
//! Rules on its characters [SR3, SR5 to SR8] and the General Rules on its
//! escape [GR3b, GR3c]. What breaks them is no regular expression \[GR2\],
//! but the zero-length pattern, whose language is the zero-length string
//! \[GR7u\].
//!
//! The Format is read as it is written, so `a|`, `()`, `a**`, `{0}` and a
//! bracket of no enumeration are none. A character is a character
//! specifier unless SR5 names it, and SR5 does not name `}`, `.`, `$` or
//! `:`, which are themselves. A range \[GR5a\] is of the characters whose
//! code points lie between its ends, the order of the one collation family
//! SIMILAR is taken under (RULES.md D1446).

use super::super::class::CharSet;
use super::super::parse::{MAX_NESTING, Node, Quantity};
use crate::error::{Code, Result, SqlError, SqlState};

/// [SR5, SR6] The characters a `<non-escaped character>` is not, and
/// what an `<escaped character>`'s second character is, but the escape.
const SPECIAL: [char; 13] = ['[', ']', '(', ')', '|', '^', '-', '+', '*', '_', '%', '?', '{'];
/// The characters of `[:` and of `:]`.
const COLON_BRACKET: usize = 2;
/// The base of a `<low value>` or `<high value>`'s digits.
const DECIMAL: u32 = 10;
/// [ISO/IEC 9075-2:2023 §5.1] `<simple Latin upper-case letter>`s.
const UPPER: (u32, u32) = (0x41, 0x5A);
/// [§5.1] `<simple Latin lower-case letter>`s.
const LOWER: (u32, u32) = (0x61, 0x7A);
/// [§5.1] `<digit>`s.
const DIGIT: (u32, u32) = (0x30, 0x39);
/// [§5.1] `<space>`.
const SPACE: (u32, u32) = (0x20, 0x20);
/// \[SR3\] The `<regular character set identifier>`s.
const ALPHA: &str = "ALPHA";
const UPPER_NAME: &str = "UPPER";
const LOWER_NAME: &str = "LOWER";
const DIGIT_NAME: &str = "DIGIT";
const ALNUM: &str = "ALNUM";
const SPACE_NAME: &str = "SPACE";
const WHITESPACE_NAME: &str = "WHITESPACE";
/// [§4.3.4 NOTE 7] The whitespace characters: those of Unicode 13.0's
/// property White_Space, the version the regular expressions' tables are
/// of (RULES.md D61).
const WHITESPACE: [(u32, u32); 10] = [
    (0x9, 0xD),
    (0x20, 0x20),
    (0x85, 0x85),
    (0xA0, 0xA0),
    (0x1680, 0x1680),
    (0x2000, 0x200A),
    (0x2028, 0x2029),
    (0x202F, 0x202F),
    (0x205F, 0x205F),
    (0x3000, 0x3000),
];

/// The error of a pattern no `<regular expression>`, `why` \[GR2\].
fn invalid(why: &str) -> SqlError {
    SqlError::new(Code::Data, format!("[ISO/IEC 9075-2:2023 §8.6 GR2] the pattern of SIMILAR is not a regular expression: {why}"))
        .with_state(SqlState::INVALID_REGULAR_EXPRESSION)
}

/// The error of a pattern beyond Turborel's limits, `why` (RULES.md D18).
fn beyond(why: &str) -> SqlError {
    SqlError::new(Code::Unsupported, format!("[DESIGN] the pattern of SIMILAR is beyond turborel's limits: {why}"))
}

/// The characters of every string of length 1 \[GR7i\].
fn any() -> CharSet {
    CharSet::default().complement()
}

/// [GR7m to GR7s] The characters of the `<regular character set
/// identifier>` `name`, upper case; none if SR3 names it not.
fn named_set(name: &str) -> Option<CharSet> {
    let ranges = match name {
        ALPHA => vec![UPPER, LOWER],
        UPPER_NAME => vec![UPPER],
        LOWER_NAME => vec![LOWER],
        DIGIT_NAME => vec![DIGIT],
        ALNUM => vec![UPPER, LOWER, DIGIT],
        SPACE_NAME => vec![SPACE],
        WHITESPACE_NAME => WHITESPACE.to_vec(),
        _ => return None,
    };
    Some(CharSet::of(ranges))
}

/// A `<similar pattern>` being read.
pub(super) struct Reader {
    chars: Vec<char>,
    at: usize,
    escape: Option<char>,
}

impl Reader {
    /// `pattern`, to be read with `escape` its escape character.
    pub(super) fn new(pattern: &str, escape: Option<char>) -> Reader {
        Reader { chars: pattern.chars().collect(), at: 0, escape }
    }

    /// The pattern read: a `<regular expression>`, or nothing if it is the
    /// zero-length string [GR2, GR7u].
    pub(super) fn pattern(mut self) -> Result<Node> {
        if self.chars.is_empty() {
            return Ok(Node::Empty);
        }
        let node = self.regular_expression(0)?;
        match self.peek() {
            None => Ok(node),
            Some(c) => Err(self.invalid(&format!("'{c}' closes nothing"))),
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn take(&mut self) {
        self.at = self.at.saturating_add(1);
    }

    /// Whether `c`, as the Format reads it, not as an escape, is next.
    fn at_special(&self, c: char) -> bool {
        self.peek() == Some(c) && self.escape != Some(c)
    }

    /// Takes `c` if `at_special` says it is next.
    fn accept(&mut self, c: char) -> bool {
        let found = self.at_special(c);
        if found {
            self.take();
        }
        found
    }

    /// The error `why`, at the character next.
    fn invalid(&self, why: &str) -> SqlError {
        invalid(&format!("{why} (at character {})", self.at.saturating_add(1)))
    }

    /// `<regular expression>` ::= `<regular term>` | `<regular
    /// expression>` `<vertical bar>` `<regular term>`, `depth` groups deep.
    fn regular_expression(&mut self, depth: usize) -> Result<Node> {
        if depth > MAX_NESTING {
            return Err(beyond(&format!("groups nest more than {MAX_NESTING} deep")));
        }
        let mut terms = vec![self.regular_term(depth)?];
        while self.accept('|') {
            terms.push(self.regular_term(depth)?);
        }
        Ok(if terms.len() == 1 { terms.pop().unwrap_or(Node::Empty) } else { Node::Alt(terms) })
    }

    /// `<regular term>` ::= `<regular factor>` | `<regular term>`
    /// `<regular factor>`: one factor at least.
    fn regular_term(&mut self, depth: usize) -> Result<Node> {
        let mut factors = Vec::new();
        while self.peek().is_some() && !self.at_special('|') && !self.at_special(')') {
            factors.push(self.regular_factor(depth)?);
        }
        match factors.len() {
            0 => Err(self.invalid("a <regular term> has no <regular factor>")),
            1 => Ok(factors.pop().unwrap_or(Node::Empty)),
            _ => Ok(Node::Concat(factors)),
        }
    }

    /// `<regular factor>` ::= `<regular primary>`, alone or with `*`, `+`,
    /// `?` or a `<repeat factor>`.
    fn regular_factor(&mut self, depth: usize) -> Result<Node> {
        let primary = self.regular_primary(depth)?;
        let (min, max) = if self.accept('*') {
            (0, None)
        } else if self.accept('+') {
            (1, None)
        } else if self.accept('?') {
            (0, Some(1))
        } else if self.accept('{') {
            self.repeat_factor()?
        } else {
            return Ok(primary);
        };
        Ok(Node::Repeat(Box::new(primary), Quantity { min, max, greedy: true }))
    }

    /// The rest of a `<repeat factor>`, after its `{`: `<low value>`
    /// \[`<upper limit>`\] `}`, of digits alone \[SR7\], the low value
    /// positive and the high value no less \[SR8\]. An upper limit of no
    /// high value is of the value's length \[GR6c\], which no value is
    /// longer than, so it is no most.
    fn repeat_factor(&mut self) -> Result<(u32, Option<u32>)> {
        let low = self.value()?.ok_or_else(|| self.invalid("a '{' is followed by a <low value>"))?;
        if low == 0 {
            return Err(self.invalid("a <low value> is a positive integer, not 0"));
        }
        let high = if self.accept(',') { self.value()? } else { Some(low) };
        if self.peek() != Some('}') {
            return Err(self.invalid("a <repeat factor> is closed by '}'"));
        }
        self.take();
        if let Some(most) = high.filter(|h| *h < low) {
            return Err(self.invalid(&format!("the <high value> {most} is less than the <low value> {low}")));
        }
        Ok((low, high))
    }

    /// The `<unsigned decimal integer>` whose digits are next, if any are.
    fn value(&mut self) -> Result<Option<u32>> {
        let mut n: Option<u32> = None;
        while let Some(d) = self.peek().and_then(|c| c.to_digit(DECIMAL)) {
            let more = n.unwrap_or(0).checked_mul(DECIMAL).and_then(|m| m.checked_add(d));
            n = Some(more.ok_or_else(|| beyond("a repeat factor's value is too large to count"))?);
            self.take();
        }
        Ok(n)
    }

    /// `<regular primary>` ::= `<character specifier>` | `<percent>` |
    /// `<regular character set>` | ( `<regular expression>` ).
    fn regular_primary(&mut self, depth: usize) -> Result<Node> {
        if let Some(c) = self.character_specifier()? {
            return Ok(Node::Set(CharSet::single(c)));
        }
        let Some(c) = self.peek() else { return Err(self.invalid("a <regular primary> is missing")) };
        self.take();
        match c {
            // [GR7f] Strings of any length.
            '%' => Ok(Node::Repeat(Box::new(Node::Set(any())), Quantity { min: 0, max: None, greedy: true })),
            '_' => Ok(Node::Set(any())),
            '[' => self.regular_character_set().map(Node::Set),
            '(' => {
                let inner = self.regular_expression(depth.saturating_add(1))?;
                if !self.accept(')') {
                    return Err(self.invalid("a '(' is not closed"));
                }
                Ok(Node::Group(Box::new(inner), None))
            }
            _ => Err(self.invalid(&format!("'{c}' begins no <regular primary>"))),
        }
    }

    /// The `<character specifier>` next, taken, as the character it
    /// represents [SR5, SR6]; none, nothing taken, if a character SR5
    /// names is next, or nothing is.
    ///
    /// # Errors
    ///
    /// The escape before a character it does not escape: SQLSTATE 2200C
    /// if the escape is one SR5 names, which is then written alone
    /// \[GR3b\], else 2201B \[GR2\].
    fn character_specifier(&mut self) -> Result<Option<char>> {
        let Some(c) = self.peek() else { return Ok(None) };
        if Some(c) != self.escape {
            if SPECIAL.contains(&c) {
                return Ok(None);
            }
            self.take();
            return Ok(Some(c));
        }
        self.take();
        let escaped = self.peek().filter(|second| SPECIAL.contains(second) || Some(*second) == self.escape);
        let Some(second) = escaped else { return Err(self.unescaped(c)) };
        self.take();
        Ok(Some(second))
    }

    /// The error of the escape `c` before no character it escapes.
    fn unescaped(&self, c: char) -> SqlError {
        if !SPECIAL.contains(&c) {
            return self.invalid(&format!("the escape character '{c}' is followed by no character it escapes"));
        }
        let why = format!(
            "[ISO/IEC 9075-2:2023 §8.6 GR3b] the escape '{c}' of SIMILAR is in its pattern outside an escaped character (at character {})",
            self.at
        );
        SqlError::new(Code::Data, why).with_state(SqlState::INVALID_USE_OF_ESCAPE_CHARACTER)
    }

    /// The rest of a `<regular character set>`, after its `[`: of the
    /// enumerations \[GR7j\], of every character but those after a `^`
    /// \[GR7k\], or of those before a `^` but those after it \[GR7l\].
    fn regular_character_set(&mut self) -> Result<CharSet> {
        if self.accept('^') {
            let excluded = self.enumerations()?;
            self.close_bracket()?;
            return Ok(any().minus(&excluded));
        }
        let included = self.enumerations()?;
        if self.accept('^') {
            let excluded = self.enumerations()?;
            self.close_bracket()?;
            return Ok(included.minus(&excluded));
        }
        self.close_bracket()?;
        Ok(included)
    }

    /// Takes the `]` that closes a `<regular character set>`.
    fn close_bracket(&mut self) -> Result<()> {
        if self.accept(']') { Ok(()) } else { Err(self.invalid("a '[' is not closed by ']'")) }
    }

    /// `<character enumeration>`..., one at least: the characters of
    /// each.
    fn enumerations(&mut self) -> Result<CharSet> {
        let mut set = self.character_enumeration()?;
        while self.peek().is_some() && !self.at_special(']') && !self.at_special('^') {
            set = set.union(&self.character_enumeration()?);
        }
        Ok(set)
    }

    /// `<character enumeration>` ::= `<character specifier>` \[`-`
    /// `<character specifier>`\] | `[:` `<regular character set
    /// identifier>` `:]`. A range is of the code points from its first to
    /// its last, none if the first is the greater \[GR5a\].
    fn character_enumeration(&mut self) -> Result<CharSet> {
        if self.at_special('[') && self.chars.get(self.at.saturating_add(1)) == Some(&':') {
            self.at = self.at.saturating_add(COLON_BRACKET);
            return self.identified();
        }
        let Some(first) = self.character_specifier()? else { return Err(self.invalid("a <character enumeration> is missing")) };
        if !self.accept('-') {
            return Ok(CharSet::single(first));
        }
        let Some(last) = self.character_specifier()? else { return Err(self.invalid("a '-' is followed by no <character specifier>")) };
        Ok(CharSet::of(vec![(u32::from(first), u32::from(last))]))
    }

    /// The rest of `[:` `<regular character set identifier>` `:]`, after
    /// its `[:`: the characters it names [SR3, GR7m to GR7s], a regular
    /// identifier's letters read as upper case.
    ///
    /// # Errors
    ///
    /// SQLSTATE 2200B if the escape is `:` \[GR3c\]; 2201B if the identifier
    /// is none of SR3's or is not closed.
    fn identified(&mut self) -> Result<CharSet> {
        if self.escape == Some(':') {
            let why = "[ISO/IEC 9075-2:2023 §8.6 GR3c] the escape of SIMILAR is ':' in a pattern of a <regular character set identifier>";
            return Err(SqlError::new(Code::Data, why).with_state(SqlState::ESCAPE_CHARACTER_CONFLICT));
        }
        let from = self.at;
        while self.peek().is_some_and(|c| c != ':') {
            self.take();
        }
        let name: String = self.chars.get(from..self.at).unwrap_or_default().iter().collect::<String>().to_ascii_uppercase();
        if self.peek() != Some(':') || self.chars.get(self.at.saturating_add(1)) != Some(&']') {
            return Err(self.invalid("a '[:' is not closed by ':]'"));
        }
        self.at = self.at.saturating_add(COLON_BRACKET);
        named_set(&name)
            .ok_or_else(|| self.invalid(&format!("'{name}' is none of ALPHA, UPPER, LOWER, DIGIT, ALNUM, SPACE and WHITESPACE")))
    }
}
