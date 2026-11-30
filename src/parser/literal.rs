//! The `<value specification>` and `<literal>` grammar [X3.135-1986 §5.2,
//! §5.6]. It covers USER and the other user functions, parameters, character and bit
//! strings and exact and approximate numbers, a number no type of this
//! implementation holds breaking a Syntax Rule [ISO/IEC 9075-2:2023 §5.3
//! SR29, SR30] (RULES.md D970); datetime and interval literals are read in
//! `parser/datetime.rs` and `parser/interval.rs`.

use super::Parser;
use crate::ast::{Literal, UserFunction, ValueSpecification};
use crate::error::{Code, Result, SqlError};
use crate::lexer::{Tok, delim, kw};
use crate::value::{Decimal, MAX_EXACT_PRECISION};

/// [ISO/IEC 9075-2:2023 §6.4] CURRENT_ROLE, a `<reserved word>` there.
/// \[DESIGN\] Here it is a `<regular identifier>` that stands alone, so a
/// column or routine of that name keeps its meaning (RULES.md D330).
pub(crate) const CURRENT_ROLE: &str = "CURRENT_ROLE";

impl Parser {
    /// The `?`s before the token at hand. They are counted on from the position
    /// last counted to, or from the start if the parser backtracked before
    /// it.
    pub(in crate::parser) fn questions_before(&mut self) -> usize {
        let (from, before) = if self.questions.0 <= self.pos { self.questions } else { (0, 0) };
        let between = self.toks.get(from..self.pos).unwrap_or_default();
        let n = before.saturating_add(between.iter().filter(|t| matches!(t.tok, Tok::Delimiter(delim::QUESTION))).count());
        self.questions = (self.pos, n);
        n
    }

    /// The numbers of the `?`s read since `before` of them were read, as
    /// `value_specification` numbers them.
    pub(in crate::parser) fn questions_since(&mut self, before: usize) -> Vec<usize> {
        let now = self.questions_before();
        (before..now).map(|place| self.numbers.get(place).copied().unwrap_or(place)).collect()
    }

    /// [X3.135-1986 §5.6] `<value specification>` ::= `<literal>` | USER
    /// | CURRENT_USER | CURRENT_ROLE | SESSION_USER | SYSTEM_USER | `<parameter
    /// specification>` | `<dynamic parameter specification>` [ISO/IEC
    /// 9075:1992 §6.2]
    pub(super) fn value_specification(&mut self) -> Result<ValueSpecification> {
        if let Some(user) = self.user_function() {
            return Ok(ValueSpecification::User(user));
        }
        if self.at_parameter() {
            return Ok(ValueSpecification::Parameter(self.parameter_specification()?));
        }
        if self.is_delim(delim::COLON) {
            return Err(self.unsupported("<variable specification> (embedded SQL)"));
        }
        if self.is_delim(delim::QUESTION) {
            // [ISO/IEC 9075:1992 §6.2 SR2] only in a statement being prepared.
            let Some(read) = self.dynamic else {
                return Err(self.rule("[ISO/IEC 9075:1992 §6.2 SR2] a <dynamic parameter specification> is in a prepared statement only"));
            };
            // Numbered by the ones before it in the text, so one read again
            // as the parser backtracks keeps its number.
            let place = self.questions_before();
            let index = self.numbers.get(place).copied().unwrap_or(place);
            let at = self.here();
            self.advance();
            self.dynamic = Some(read.max(index.saturating_add(1)));
            return Ok(ValueSpecification::Dynamic { index, at });
        }
        Ok(ValueSpecification::Literal(self.literal()?))
    }

    /// [ISO/IEC 9075:1992 §6.2] USER, CURRENT_USER, SESSION_USER or
    /// SYSTEM_USER, taken, if one is next; [ISO/IEC 9075-2:2023 §6.4]
    /// CURRENT_ROLE, too, written as a `<regular identifier>` that no
    /// period or left parenthesis follows. Otherwise it is a column's or a
    /// routine's name, and a `<delimited identifier>` always is.
    pub(super) fn user_function(&mut self) -> Option<UserFunction> {
        if self.at_current_role() {
            self.advance();
            return Some(UserFunction::Role);
        }
        let user = match self.peek() {
            // [SR3] USER is CURRENT_USER.
            Tok::KeyWord(kw::USER) | Tok::KeyWord(kw::CURRENT_USER) => UserFunction::Current,
            Tok::KeyWord(kw::SESSION_USER) => UserFunction::Session,
            Tok::KeyWord(kw::SYSTEM_USER) => UserFunction::System,
            Tok::KeyWord(_)
            | Tok::Identifier(_)
            | Tok::ExactNumeric(_)
            | Tok::ApproximateNumeric(_)
            | Tok::CharacterString(_)
            | Tok::BinaryString(_)
            | Tok::Introducer(_)
            | Tok::LargeObjectLength(_)
            | Tok::Delimiter(_)
            | Tok::End => return None,
        };
        self.advance();
        Some(user)
    }

    /// Whether CURRENT_ROLE is next, as `user_function` reads it. Its token is
    /// as wide as the word, so it is not delimited by double quotes.
    pub(super) fn at_current_role(&self) -> bool {
        let t = self.token_at(0);
        let regular = t.end.checked_sub(t.start) == Some(CURRENT_ROLE.len());
        matches!(&t.tok, Tok::Identifier(w) if w == CURRENT_ROLE)
            && regular
            && !matches!(self.peek_at(1), Tok::Delimiter(delim::PERIOD | delim::LEFT_PAREN))
    }

    /// Is the current "+" or "-" written directly against a numeric literal?
    /// [X3.135-1986 §5.2] makes the sign part of an `<exact numeric literal>`, and [X3.135-1986 §5.3 SR1] says
    /// a token contains no `<space>`, so "-5" is one literal and "- 5" is not.
    pub(super) fn sign_attached(&self) -> bool {
        let (Some(sign), Some(number)) = (self.toks.get(self.pos), self.toks.get(self.pos.saturating_add(1))) else {
            return false;
        };
        matches!(sign.tok, Tok::Delimiter(delim::PLUS) | Tok::Delimiter(delim::MINUS))
            && matches!(number.tok, Tok::ExactNumeric(_) | Tok::ApproximateNumeric(_))
            && number.start == sign.end
    }

    /// `<literal>` ::= `<character string literal>` | `<numeric literal>` |
    /// `<datetime literal>` | `<interval literal>` [ISO/IEC 9075:1992 §5.3]
    /// | `<binary string literal>` | `<boolean literal>` [ISO/IEC
    /// 9075-2:2023 §5.3]
    pub(super) fn literal(&mut self) -> Result<Literal> {
        if self.at_datetime_literal() {
            return self.datetime_literal();
        }
        if self.at_interval_literal() {
            return self.interval_literal();
        }
        // [ISO/IEC 9075:1992 §5.3] <introducer><character set specification>
        // before a <character string literal>.
        if matches!(self.peek(), Tok::Introducer(_)) && matches!(self.peek_at(1), Tok::CharacterString(_)) {
            self.introducer();
        }
        let mut negative = false;
        if self.sign_attached() {
            negative = self.is_delim(delim::MINUS);
            self.advance();
        }
        let at = self.here();
        let lit = match self.peek().clone() {
            Tok::CharacterString(s) => Literal::Character(s),
            Tok::BinaryString(b) => Literal::Binary(b),
            Tok::ExactNumeric(t) => {
                // [ISO/IEC 9075-2:2023 §5.3 SR29] a literal no exact type
                // holds breaks a Syntax Rule (RULES.md D970).
                let d = parse_exact(&t).map_err(|m| SqlError::at(Code::SyntaxRule, at, m))?;
                Literal::Exact(if negative { d.negated() } else { d })
            }
            Tok::ApproximateNumeric(t) => {
                let f = parse_approximate(&t, at)?;
                Literal::Approximate(if negative { -f } else { f })
            }
            // [ISO/IEC 9075-2:2023 §5.3] <boolean literal> ::= TRUE | FALSE
            // | UNKNOWN, UNKNOWN the null value [GR14, NOTE 132].
            Tok::KeyWord(kw::TRUE) => Literal::Boolean(Some(true)),
            Tok::KeyWord(kw::FALSE) => Literal::Boolean(Some(false)),
            Tok::KeyWord(kw::UNKNOWN) => Literal::Boolean(None),
            Tok::KeyWord(_) | Tok::Identifier(_) | Tok::Introducer(_) | Tok::LargeObjectLength(_) | Tok::Delimiter(_) | Tok::End => {
                return Err(self.syntax("expected a <literal>"));
            }
        };
        self.advance();
        Ok(lit)
    }
}

/// [X3.135-1986 §5.2 GR2, SR3, SR4] the value, precision and scale of an
/// `<exact numeric literal>`; one of more digits than the maximum
/// precision, which no exact numeric type holds, breaks [ISO/IEC
/// 9075-2:2023 §5.3 SR29].
fn parse_exact(text: &str) -> std::result::Result<Decimal, String> {
    let (int, frac) = text.split_once('.').unwrap_or((text, ""));
    // [X3.135-1986 §5.2 SR4] precision is the number of <digit>s it contains.
    let digits = u32::try_from(int.len().saturating_add(frac.len())).unwrap_or(u32::MAX);
    if digits > MAX_EXACT_PRECISION {
        return Err(format!(
            "[ISO/IEC 9075-2:2023 §5.3 SR29] no exact type holds {text}, of {digits} digits; the maximum precision is {MAX_EXACT_PRECISION}"
        ));
    }
    // At most MAX_EXACT_PRECISION digits, which the lexer guarantees are
    // digits, always fit an i128, so neither fallback below is ever taken.
    let units: i128 = format!("{int}{frac}").parse().unwrap_or(0);
    let scale = u32::try_from(frac.len()).unwrap_or(MAX_EXACT_PRECISION);
    Ok(Decimal::new(units, scale))
}

/// [X3.135-1986 §5.2 GR3] mantissa times 10 to the exponent, for the
/// `<approximate numeric literal>` `text` at character `at`; one beyond
/// the range of the approximate types breaks [ISO/IEC 9075-2:2023 §5.3
/// SR30], its one syntax error [NOTE 130] (RULES.md D970).
fn parse_approximate(text: &str, at: usize) -> Result<f64> {
    let Some((mantissa, exponent)) = text.split_once(['E', 'e']) else {
        return Err(SqlError::at(Code::Syntax, at, format!("[X3.135-1986 §5.2 Format] {text} is not an <approximate numeric literal>")));
    };
    // Give "5." and ".5" the digits Rust's float parser wants on both sides.
    let mantissa = if mantissa.contains('.') { format!("0{mantissa}0") } else { mantissa.to_string() };
    format!("{mantissa}e{exponent}").parse::<f64>().ok().filter(|f| f.is_finite()).ok_or_else(|| {
        SqlError::at(
            Code::SyntaxRule,
            at,
            format!("[ISO/IEC 9075-2:2023 §5.3 SR30] {text} is outside the range of this implementation's approximate numbers"),
        )
    })
}
