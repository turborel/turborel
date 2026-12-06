//! [ISO/IEC 9075-2:2023 §6.31, §6.33] The `<regex subject string>` of a
//! regular expression function and the units its positions count [§9.28
//! GR11b]. A character string's characters are read in memory. A
//! character large object's are read a chunk at a time
//! (`regex/lob_text.rs`) and never held whole (RULES.md D79).

use std::borrow::Cow;

use super::{CHARACTERS, OCTETS};
use crate::error::{Code, Result, SqlError, fail};
use crate::functions::strings::text;
use crate::regex::{Ascii, LobText, Text, Utf8};
use crate::value::Value;
use crate::value::lob::{CHUNK_OCTETS, Lob};

/// \[DESIGN\] The most octets of a pattern, flag or replacement given as
/// a character large object that are read, whole, into memory. It is a
/// chunk's (RULES.md D79). A pattern compiles to at most `MAX_INSTRUCTIONS`
/// instructions, so a longer one is of no use.
const SHORT_OCTETS: usize = CHUNK_OCTETS;

/// A subject's characters.
pub(super) enum Body<'v> {
    /// A character string's, in memory.
    Chars(Vec<char>),
    /// A character string's of ASCII alone, read where it lies (RULES.md
    /// D1188). Its octets are its characters.
    Ascii(Ascii<'v>),
    /// Any other character string's, read where it lies too (RULES.md
    /// D1189). Its positions are the octets its characters begin at.
    Utf8(Utf8<'v>),
    /// A character large object's, read a chunk at a time.
    Lob(LobText<'v>),
}

/// Runs `$e` with `$t` the text of the subject `$s`, of whichever kind.
/// Each kind gets code of its own, so no kind is read through a dynamic
/// call.
macro_rules! on_text {
    ($s:expr, $t:ident => $e:expr) => {
        match &$s.body {
            $crate::functions::regex::subject::Body::Chars(chars) => {
                let $t = chars.as_slice();
                $e
            }
            $crate::functions::regex::subject::Body::Ascii(ascii) => {
                let $t = ascii;
                $e
            }
            $crate::functions::regex::subject::Body::Utf8(utf8) => {
                let $t = utf8;
                $e
            }
            $crate::functions::regex::subject::Body::Lob(lob) => {
                let $t = lob;
                $e
            }
        }
    };
}
pub(super) use on_text;

/// A subject string, and the units its positions and lengths count.
pub(super) struct Subject<'v> {
    pub(super) body: Body<'v>,
    octets: bool,
}

impl<'v> Subject<'v> {
    /// `value` counted in `units`, a `<char length units>`. None if it is
    /// null.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 of a large object that cannot be read as characters, or
    /// of units that are neither CHARACTERS nor OCTETS.
    pub(super) fn new(value: &'v Value, units: &Value) -> Result<Option<Subject<'v>>> {
        let octets = octets(units)?;
        let body = match value {
            Value::Null => return Ok(None),
            Value::Lob(lob) => Body::Lob(LobText::new(lob)?),
            Value::Char(s) => body_of(s),
            Value::Exact(_)
            | Value::Approx(_)
            | Value::DecFloat(_)
            | Value::Binary(_)
            | Value::Bool(_)
            | Value::Datetime(_)
            | Value::Interval(_)
            | Value::Array(_)
            | Value::Multiset(_)
            | Value::Structured(_)
            | Value::Reference(_)
            | Value::Row(_)
            | Value::Json(_)
            | Value::Extension(_)
            | Value::Xml(_) => Body::Chars(text(value)?.unwrap_or_default().chars().collect()),
        };
        Ok(Some(Subject { body, octets }))
    }

    /// \[DESIGN\] (RULES.md D1188) `text`, a character string of a vector
    /// of them, counted in octets if `octets`, else in characters. It is as
    /// `new` of its value, with no value made and the units read once for
    /// the vector (`octets`, RULES.md D1311).
    pub(super) fn of_text(text: &'v str, octets: bool) -> Subject<'v> {
        Subject { body: body_of(text), octets }
    }

    /// \[DESIGN\] (RULES.md D1347) As `of_text`, but `ascii` may say already
    /// whether every octet of `text` is one of ASCII. A vector's strings are
    /// read once for them all so.
    pub(super) fn of_known(text: &'v str, octets: bool, ascii: Option<bool>) -> Subject<'v> {
        let Some(ascii) = ascii else { return Subject::of_text(text, octets) };
        let body = Ascii::of_known(text, ascii).map_or_else(|| Body::Utf8(Utf8::of(text)), Body::Ascii);
        Subject { body, octets }
    }

    /// The position past its last character.
    pub(super) fn len(&self) -> usize {
        on_text!(self, t => t.len())
    }

    /// The units before position `at`.
    fn units_before(&self, at: usize) -> Result<u64> {
        let counted = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);
        if let Body::Utf8(utf8) = &self.body {
            // Its positions count octets.
            return Ok(counted(if self.octets { at } else { utf8.span(0, at).chars().count() }));
        }
        if !self.octets {
            return Ok(counted(at));
        }
        match &self.body {
            Body::Chars(chars) => Ok(counted(chars.iter().take(at).map(|c| c.len_utf8()).sum())),
            Body::Ascii(_) | Body::Utf8(_) => Ok(counted(at)),
            Body::Lob(lob) => lob.octet_of_char(at),
        }
    }

    /// The position, from 1, of character `at`.
    ///
    /// # Errors
    ///
    /// As reading the chunk it is in fails.
    pub(super) fn position(&self, at: usize) -> Result<i128> {
        Ok(i128::from(self.units_before(at)?).saturating_add(1))
    }

    /// The position of the character that `sp`, a start position, names.
    /// None if it is less than 1 or past the string's length [§6.31
    /// GR18b ii]. An octet within a character names the next character
    /// (UV074).
    ///
    /// # Errors
    ///
    /// As reading the chunk it is in fails.
    #[inline]
    pub(super) fn start(&self, sp: i128) -> Result<Option<usize>> {
        // The first position is the first character's, of any string
        // that has one, whatever the units, so nothing is counted. It is
        // decided where it is asked, each string of a vector asking it
        // (RULES.md D4034).
        if sp == 1 {
            return Ok((self.len() > 0).then_some(0));
        }
        self.counted_start(sp)
    }

    /// `start` of a start position other than 1, counted.
    #[inline(never)]
    fn counted_start(&self, sp: i128) -> Result<Option<usize>> {
        let length = self.units_before(self.len())?;
        let Some(offset) = sp.checked_sub(1).and_then(|o| u64::try_from(o).ok()).filter(|o| *o < length) else { return Ok(None) };
        if let Body::Utf8(utf8) = &self.body {
            return Ok(usize::try_from(offset).ok().map(|units| placed(utf8.text(), units, self.octets)));
        }
        if !self.octets {
            return Ok(usize::try_from(offset).ok());
        }
        match &self.body {
            Body::Chars(chars) => {
                let mut before = 0_u64;
                // Within the last character names the string's end.
                let found = chars.iter().position(|c| {
                    let reached = before >= offset;
                    before = before.saturating_add(u64::try_from(c.len_utf8()).unwrap_or(u64::MAX));
                    reached
                });
                Ok(Some(found.unwrap_or(chars.len())))
            }
            Body::Ascii(_) | Body::Utf8(_) => Ok(usize::try_from(offset).ok()),
            Body::Lob(lob) => lob.char_of_octet(offset).map(Some),
        }
    }

    /// What lies from position `start` to position `end`, as a string,
    /// or as a slice of the large object, which copies none of its
    /// octets.
    ///
    /// # Errors
    ///
    /// As reading the chunks its ends are in fails.
    pub(super) fn substring(&self, start: usize, end: usize) -> Result<Value> {
        match &self.body {
            Body::Chars(chars) => Ok(Value::Char(chars.get(start..end).unwrap_or_default().iter().collect())),
            Body::Ascii(ascii) => Ok(Value::Char(ascii.span(start, end).into())),
            Body::Utf8(utf8) => Ok(Value::Char(utf8.span(start, end).into())),
            Body::Lob(lob) => slice(lob.lob(), start, end).map(Value::Lob),
        }
    }
}

/// \[DESIGN\] (RULES.md D1189) The position in `text`, read where it
/// lies, of the character that `units` units lie before, all within the
/// text. The units are octets if `octets`, an octet within a character
/// naming the next character (UV074), and characters if not.
fn placed(text: &str, units: usize, octets: bool) -> usize {
    if octets {
        return (units..text.len()).find(|&at| text.is_char_boundary(at)).unwrap_or(text.len());
    }
    text.char_indices().nth(units).map_or(text.len(), |(at, _)| at)
}

/// Whether `units`, a `<char length units>`, are octets.
///
/// # Errors
///
/// SQLCODE -910 of units that are neither.
pub(super) fn octets(units: &Value) -> Result<bool> {
    match text(units)? {
        Some(OCTETS) => Ok(true),
        Some(CHARACTERS) => Ok(false),
        Some(_) | None => fail(Code::Api, "[DESIGN] a regular expression function was given units that are none"),
    }
}

/// The characters of the character string `s`, read where they lie.
/// They are read by their octets as they are if all are ASCII's
/// (RULES.md D1188), and each is decoded as it is read if not (RULES.md
/// D1189).
fn body_of(s: &str) -> Body<'_> {
    Ascii::of(s).map_or_else(|| Body::Utf8(Utf8::of(s)), Body::Ascii)
}

/// Characters `start` to `end` of `lob`.
///
/// # Errors
///
/// As reading the chunks its ends are in fails.
pub(super) fn slice(lob: &Lob, start: usize, end: usize) -> Result<Lob> {
    let at = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);
    lob.slice_chars(at(start), at(end.saturating_sub(start)))
}

/// The text of a pattern, flag or replacement `v`. None if it is null. A
/// character large object's is read whole, being short.
///
/// # Errors
///
/// SQLCODE -900 of a large object longer than `SHORT_OCTETS`. SQLCODE -910
/// if it cannot be read.
pub(super) fn short(v: &Value) -> Result<Option<Cow<'_, str>>> {
    let Value::Lob(lob) = v else { return Ok(text(v)?.map(Cow::Borrowed)) };
    let most = u64::try_from(SHORT_OCTETS).unwrap_or(u64::MAX);
    let Some(octets) = lob.bounded(most)? else {
        return Err(SqlError::new(
            Code::Unsupported,
            format!(
                "[DESIGN] a regular expression's pattern, flag or replacement of more than {SHORT_OCTETS} octets is beyond Turborel's limits"
            ),
        ));
    };
    let s = String::from_utf8(octets).map_err(|_| crate::value::lob::broken("a character large object's octets are not UTF-8"))?;
    Ok(Some(Cow::Owned(s)))
}
