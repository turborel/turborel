//! [ISO/IEC 9075:1992 §5.3] `<character string literal>` and [ISO/IEC
//! 9075-2:2023 §5.3] `<binary string literal>` and `<Unicode character
//! string literal>`, and their quoted parts.

use super::{QUOTE, QUOTE_REPRESENTATION_LEN, Scanner, Tok, error, is_identifier_part};
use crate::error::{Code, Result};
use crate::value::Binary;

impl Scanner {
    /// [ISO/IEC 9075:1992 §5.3] `<character string literal>` ::= '
    /// \[`<character representation>`...\] ' \[{`<separator>`... '
    /// \[`<character representation>`...\] '}...\], where `<quote
    /// representation>` ::= ''. The parts are one literal [SR1] if each
    /// separator has a `<newline>` [SR4]; it may be empty [SR9].
    pub(super) fn character_string(&mut self) -> Result<Tok> {
        self.quoted_parts().map(Tok::CharacterString)
    }

    /// The characters of a literal's quoted parts, one after another if
    /// each separator between them has a `<newline>` [ISO/IEC 9075:1992
    /// §5.3 SR1-SR4].
    pub(super) fn quoted_parts(&mut self) -> Result<String> {
        let mut value = String::new();
        loop {
            self.quoted_part(&mut value)?;
            let after = self.at;
            while self.skip_separator()? {}
            let newline = self.c.get(after..self.at).unwrap_or_default().contains(&'\n');
            if !(newline && self.peek(0) == Some(QUOTE)) {
                self.at = after;
                return Ok(value);
            }
        }
    }

    /// [ISO/IEC 9075-2:2023 §5.3] `<binary string literal>` ::= X ' pairs
    /// of `<hexit>`s, spaces between them, ' and further quoted parts, each
    /// `<hexit>` four bits \[SR20\]. X, in either case \[SR6\], is the next
    /// character. Spaces are passed over \[SR4\], and the parts are one
    /// literal as a character string literal's are \[SR5, SR7\].
    pub(super) fn binary_string(&mut self) -> Result<Tok> {
        let start = self.at;
        self.advance(1);
        let hexits = self.quoted_parts()?;
        Binary::of_hex(&hexits).map(Tok::BinaryString).ok_or_else(|| {
            let msg = "[ISO/IEC 9075-2:2023 §5.3] a <binary string literal> holds pairs of <hexit>s and spaces, and nothing else";
            error(Code::Lexical, start, msg)
        })
    }

    /// [ISO/IEC 9075-2:2023 §5.3] `<Unicode character string literal>` ::=
    /// U&, then a character string literal's quoted parts, then a `<Unicode
    /// escape specifier>`. U is in either case \[SR3\], and no separator
    /// comes before & or the quote \[SR11\]. The parts are one \[SR2, SR7\],
    /// and then each `<Unicode escape value>` is the character it names
    /// (§5.2 SR20, SR22-SR24), by the escape character UESCAPE gives, else
    /// a backslash (§5.2 SR18, SR19). So a line break, which no quoted part
    /// holds, is written `\000A`.
    pub(super) fn unicode_string(&mut self) -> Result<Tok> {
        let start = self.at;
        self.advance(2);
        let written = self.quoted_parts()?;
        let escape = self.unicode_escape()?.unwrap_or(REVERSE_SOLIDUS);
        unescaped(&written, escape).map(Tok::CharacterString).map_err(|msg| error(Code::Lexical, start, msg))
    }

    /// The `<Unicode escape character>` of the `<Unicode escape specifier>`
    /// UESCAPE ' c ' that comes next, if one does.
    fn unicode_escape(&mut self) -> Result<Option<char>> {
        let after = self.at;
        while self.skip_separator()? {}
        let word: String = (0..UESCAPE.len()).filter_map(|k| self.peek(k)).collect();
        if !word.eq_ignore_ascii_case(UESCAPE) || self.next_is(UESCAPE.len(), is_identifier_part) {
            self.at = after;
            return Ok(None);
        }
        self.advance(UESCAPE.len());
        while self.skip_separator()? {}
        let at = self.at;
        let (Some(QUOTE), Some(c), Some(QUOTE)) = (self.peek(0), self.peek(1), self.peek(2)) else {
            return Err(error(Code::Lexical, at, "[ISO/IEC 9075-2:2023 §5.3] UESCAPE is followed by one character in quotes"));
        };
        // [ISO/IEC 9075-2:2023 §5.2 SR17]
        if c.is_ascii_hexdigit() || c == '+' || c == '"' || c.is_whitespace() {
            let msg = "[ISO/IEC 9075-2:2023 §5.2 SR17] a <Unicode escape character> is not a <hexit>, a plus sign, a quote or white space";
            return Err(error(Code::Lexical, at.saturating_add(1), msg));
        }
        self.advance(3);
        Ok(Some(c))
    }

    /// One quoted part of a `<character string literal>`, its characters
    /// added to `value`.
    fn quoted_part(&mut self, value: &mut String) -> Result<()> {
        let start = self.at;
        self.advance(1);
        loop {
            let Some(ch) = self.peek(0) else {
                return Err(error(Code::Lexical, start, "[X3.135-1986 §5.2 Format] unterminated <character string literal>"));
            };
            // [X3.135-1986 §5.1 SR1] the end-of-line indicator is not a <character>.
            if self.newline_len().is_some() {
                return Err(error(
                    Code::Lexical,
                    self.at,
                    "[X3.135-1986 §5.1 SR1] a <newline> cannot appear inside a <character string literal>",
                ));
            }
            if ch == QUOTE {
                if self.peek(1) != Some(QUOTE) {
                    self.advance(1);
                    break;
                }
                value.push(QUOTE);
                self.advance(QUOTE_REPRESENTATION_LEN);
                continue;
            }
            value.push(ch);
            self.advance(1);
        }
        Ok(())
    }
}

/// [ISO/IEC 9075-2:2023 §5.2 SR18] The `<Unicode escape character>` when
/// UESCAPE names none.
const REVERSE_SOLIDUS: char = '\\';
/// [ISO/IEC 9075-2:2023 §5.3] The key word that names a `<Unicode escape
/// character>`.
const UESCAPE: &str = "UESCAPE";

/// `written`, each `<Unicode escape value>` in it, by `escape`, taken as
/// the character it names (ISO/IEC 9075-2:2023 §5.2 SR20, SR22-SR24).
fn unescaped(written: &str, escape: char) -> std::result::Result<String, String> {
    let mut out = String::with_capacity(written.len());
    let mut rest = written.chars();
    while let Some(c) = rest.next() {
        if c != escape {
            out.push(c);
            continue;
        }
        let digits = match rest.clone().next() {
            Some(e) if e == escape => {
                rest.next();
                out.push(escape);
                continue;
            }
            Some('+') => {
                rest.next();
                6
            }
            Some(_) | None => 4,
        };
        let hexits: String = rest.by_ref().take(digits).collect();
        let point = (hexits.chars().count() == digits && hexits.chars().all(|h| h.is_ascii_hexdigit()))
            .then(|| u32::from_str_radix(&hexits, 16).ok())
            .flatten();
        let Some(named) = point.and_then(char::from_u32) else {
            return Err(format!("[ISO/IEC 9075-2:2023 §5.2 SR22, SR23] {escape}{hexits} names no character"));
        };
        out.push(named);
    }
    Ok(out)
}
