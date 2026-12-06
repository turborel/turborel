//! [ISO/IEC 9075-2:2023 §6.33, §9.29] TRANSLATE_REGEX. It gives a string
//! with one of an XQuery regular expression's matches, or all, replaced as
//! fn:replace replaces it.
//!
//! It is called with its units, CHARACTERS or OCTETS [Feature F846], and
//! with ALL or OCCURRENCE. Then come the pattern, the flag, the subject,
//! the replacement, the start position and the occurrence, 1 under ALL.
//! The parser writes those not written as their implicit values [§6.33
//! SR12]. A subject that is a character large object is read a chunk at a
//! time. The result is made as one too, and the spans between matches are
//! slices of the subject [§6.33 SR12f i].

use std::borrow::Cow;
use std::sync::Arc;

use super::subject::{Body, Subject, octets, short, slice};
use super::{Cache, as_long_as, entries, operands, parameter};
use crate::error::{Code, Result, SqlState, fail, fail_with};
use crate::functions::strings::{character, text, whole};
use crate::functions::{Arg, ScalarFunction};
use crate::lexer::kw;
use crate::params::ParameterType;
use crate::regex::{Captures, Emit, Groups, Kept, LobText, Regex, Replacement, Searcher, Text, first_past_ascii, zero_length};
use crate::storage::{Coded, Column, Mask, Texts};
use crate::value::lob::{CHUNK_OCTETS, LobBuilder, LobKind, MAX_LOB_LENGTH, TempLobs};
use crate::value::{CharUnits, DataType, MAX_CHARACTER_LENGTH, Value};

/// [ISO/IEC 9075-2:2023 §6.33] TRANSLATE_REGEX, no key word of SQL-92.
pub const TRANSLATE_REGEX: &str = "TRANSLATE_REGEX";
/// Which argument of TRANSLATE_REGEX is its subject.
pub(super) const SUBJECT: usize = 4;

/// [§6.33 SR12f i 2] The maximum length of a TRANSLATE_REGEX with a
/// replacement, the longest string (IL047).
const TRANSLATED_LENGTH: u32 = MAX_CHARACTER_LENGTH;

/// \[DESIGN\] The fewest characters of a large object's span that its
/// TRANSLATE_REGEX takes as a slice, not a copy. It is a chunk's octets'
/// worth (RULES.md D79), so the result has at most a part for each chunk.
const SLICED_CHARS: usize = CHUNK_OCTETS;

/// TRANSLATE_REGEX ( PAT FLAG FL IN RSS WITH REP FROM SP USING CLU
/// OCCURRENCE RTO ).
#[derive(Default)]
pub(super) struct Translate {
    cache: Cache,
}

impl ScalarFunction for Translate {
    fn name(&self) -> &str {
        TRANSLATE_REGEX
    }
    /// [§6.33 SR12f] If the replacement is the empty string, CHARACTER
    /// VARYING of the subject's length, or of a character large object its
    /// type. Else CHARACTER VARYING of the longest string, or of a
    /// character large object a large object of the longest (IL047).
    fn return_type(&self, args: &[DataType]) -> Result<DataType> {
        let [_, _, pattern, flag, subject, replacement, from, occurrence] = args else {
            return fail(Code::Api, "[DESIGN] TRANSLATE_REGEX takes eight operands");
        };
        let strings = [("pattern", pattern), ("flag", flag), ("subject", subject), ("replacement", replacement)];
        operands(TRANSLATE_REGEX, &strings, &[("start position", from), ("occurrence", occurrence)])?;
        // A large object is never of length 0 [§6.1 SR17].
        let empty = !replacement.is_lob() && character(TRANSLATE_REGEX, replacement)? == 0;
        if empty {
            return as_long_as(TRANSLATE_REGEX, subject);
        }
        if subject.is_lob() {
            return Ok(DataType::Lob { kind: LobKind::Character, length: MAX_LOB_LENGTH, units: CharUnits::Characters });
        }
        Ok(DataType::Varying { length: TRANSLATED_LENGTH, units: CharUnits::Characters })
    }
    fn parameter_type(&self, position: usize, args: &[Option<DataType>]) -> Option<ParameterType> {
        parameter(position, args, &[2, 3, 4, 5], &[6, 7])
    }
    /// \[GR9\] Null if an operand is, or the start position is not of the
    /// string. Else the string with the match, or each match from the
    /// last, replaced.
    ///
    /// # Errors
    ///
    /// As `call_with`.
    fn call(&self, args: &[Value]) -> Result<Value> {
        self.call_with(args, None)
    }
    /// As `call`. The result of a character large object is made in `temp`
    /// if it is longer than a chunk.
    ///
    /// # Errors
    ///
    /// SQLSTATE 2201U of a match of no characters, and 2201V of a
    /// replacement that is none [§9.29]. SQLSTATE 22001 if the result is
    /// longer than the longest string, or the longest large object.
    fn call_with(&self, args: &[Value], temp: Option<&dyn TempLobs>) -> Result<Value> {
        let [units, every, pattern, flag, subject, replacement, from, occurrence] = args else {
            return fail(Code::Api, "[DESIGN] TRANSLATE_REGEX takes eight operands");
        };
        let Some((regex, asked)) = self.asked([units, every, pattern, flag, replacement, from, occurrence])? else {
            return Ok(Value::Null);
        };
        asked.of(subject, (&mut regex.once(), &mut None), temp)
    }
    /// \[DESIGN\] (RULES.md D1188, D363) Over a vector of subjects in
    /// memory, with every other operand a constant. The pattern is compiled,
    /// its replacement read and its searcher made once for the vector, so
    /// its automaton is kept from one subject to the next. Of a
    /// dictionary's codes, each entry a row reads is translated once, and
    /// the rows keep their codes (RULES.md D1291). None of any other
    /// operands, so each row is then called.
    fn eval_batch(&self, args: &[Arg<'_>], rows: usize) -> Option<Result<Column>> {
        let [
            Arg::Const(units),
            Arg::Const(every),
            Arg::Const(pattern),
            Arg::Const(flag),
            Arg::Column(Column::Texts(subjects)),
            Arg::Const(replacement),
            Arg::Const(from),
            Arg::Const(occurrence),
        ] = args
        else {
            return None;
        };
        Some(self.of_texts([units, every, pattern, flag, replacement, from, occurrence], subjects, rows))
    }
}

/// What a TRANSLATE_REGEX is asked beside its subject, none of it null.
struct Asked<'a> {
    units: &'a Value,
    every: &'a Value,
    replacement: Cow<'a, str>,
    start: i128,
    occurrence: &'a Value,
}

impl Translate {
    /// The pattern of `operands` compiled, and what else they ask. The
    /// operands are the units, ALL or OCCURRENCE, the pattern, the flag,
    /// the replacement, the start position and the occurrence. None if the
    /// pattern, the flag, the replacement or the start position is null
    /// \[GR9b i\].
    fn asked<'a>(&self, operands: [&'a Value; 7]) -> Result<Option<(Arc<Regex>, Asked<'a>)>> {
        let [units, every, pattern, flag, replacement, from, occurrence] = operands;
        let (Some(pattern), Some(flag), Some(replacement), Some(start)) =
            (short(pattern)?, short(flag)?, short(replacement)?, whole(Some(from))?)
        else {
            return Ok(None);
        };
        let regex = self.cache.compiled(&pattern, &flag)?;
        Ok(Some((regex, Asked { units, every, replacement, start, occurrence })))
    }

    /// `eval_batch`'s work. Each of the first `rows` of `subjects` is
    /// translated as `operands` ask, and a null gives a null. The result is
    /// a vector of texts one after another, with no value made of a subject
    /// or of what it becomes.
    fn of_texts(&self, operands: [&Value; 7], subjects: &Texts, rows: usize) -> Result<Column> {
        let Some((regex, asked)) = self.asked(operands)? else { return Ok(Column::Values(vec![Value::Null; rows])) };
        let mut state = (regex.searcher(), None, Captures::default());
        if let Some((coded, read)) = entries::read(subjects, rows) {
            let (made, given) = asked.of_each((&coded.entries, read.len()), |e| read.get(e) == Some(&true), &mut state)?;
            let nulls = entries::nulls(subjects, coded, &given);
            return Ok(Column::Texts(Texts::coded(Coded { codes: coded.codes.clone(), entries: Arc::new(made) }, nulls)));
        }
        let (mut made, given) = asked.of_each((subjects, rows), |_| true, &mut state)?;
        let nulls = Mask::from_bools(&given.iter().map(|held| !held).collect::<Vec<_>>());
        made.nulls = nulls.any().then_some(nulls);
        Ok(Column::Texts(made))
    }
}

/// Which matches a TRANSLATE_REGEX is asked to replace.
#[derive(Clone, Copy)]
enum Chosen {
    /// The occurrence is null, so the result is null \[GR9b iv 2 A I\].
    Null,
    /// An occurrence less than 1. The result is the subject as it is
    /// \[GR9b iv 2 A II\].
    Itself,
    /// These.
    Of(Which),
}

impl Asked<'_> {
    /// Which matches are replaced, as ALL or the occurrence say.
    fn chosen(&self) -> Result<Chosen> {
        if text(self.every)? == Some(kw::ALL) {
            return Ok(Chosen::Of(Which::All));
        }
        // [GR9b iv 2 A]
        let Some(occurrence) = whole(Some(self.occurrence))? else { return Ok(Chosen::Null) };
        Ok(usize::try_from(occurrence).ok().filter(|o| *o >= 1).map_or(Chosen::Itself, |o| Chosen::Of(Which::Nth(o))))
    }

    /// \[GR9\] `subject` translated. Null if it is null, or if the start
    /// position is not of it. Else it with the match, or each match from
    /// the last, replaced. `searcher` finds the matches, and the
    /// replacement is read into `with` at the first match met. The result
    /// of a character large object is made in `temp` if it is longer than
    /// a chunk.
    fn of(
        &self,
        subject: &Value,
        (searcher, with): (&mut Searcher<'_>, &mut Option<Replacement>),
        temp: Option<&dyn TempLobs>,
    ) -> Result<Value> {
        let Some(counted) = Subject::new(subject, self.units)? else { return Ok(Value::Null) };
        // [GR9b ii]
        let Some(at) = counted.start(self.start)? else { return Ok(Value::Null) };
        let which = match self.chosen()? {
            Chosen::Null => return Ok(Value::Null),
            Chosen::Itself => return Ok(subject.clone()),
            Chosen::Of(which) => which,
        };
        let mut job = Job { searcher, at, which, replacement: &self.replacement, with, found: &mut Captures::default() };
        if let Body::Lob(lob) = &counted.body {
            let mut out = Built { text: lob, builder: LobBuilder::new(LobKind::Character, temp), chars: 0 };
            job.run(lob, &mut out)?;
            return Ok(Value::Lob(out.builder.finish()?));
        }
        let mut out = String::new();
        job.put(&counted.body, &mut out)?;
        Ok(Value::Char(out.into()))
    }

    /// \[DESIGN\] (RULES.md D4034) Each of the first `count` strings of
    /// `texts` that `wanted` says is wanted, translated, one after another.
    /// One not wanted, null, or given a null gives the empty string. With
    /// them comes, of each, whether it was given a string. `state` is the
    /// searcher, the replacement once read, and the match vector, kept from
    /// one string to the next. The strings are taken in one loop, each cut
    /// where the last ended, and one job replaces the matches of them all,
    /// only its position and which matches set for each.
    fn of_each(
        &self,
        (texts, count): (&Texts, usize),
        wanted: impl Fn(usize) -> bool,
        (searcher, with, found): &mut (Searcher<'_>, Option<Replacement>, Captures),
    ) -> Result<(Texts, Vec<bool>)> {
        let (mut made, mut ends, mut given) = (String::new(), Vec::with_capacity(count), Vec::with_capacity(count));
        // The units and which matches are asked for are every string's,
        // so they are read at the first and kept (RULES.md D1311).
        let mut read: Option<(bool, Chosen)> = None;
        let mut ascii = AsciiRuns::of_vector(texts);
        let mut job = Job { searcher, at: 0, which: Which::All, replacement: &self.replacement, with, found };
        for (n, subject) in each_text(texts, count).enumerate() {
            given.push(match subject.filter(|_| wanted(n)) {
                Some(subject) => {
                    let (octets, chosen) = match read {
                        Some(asked) => asked,
                        None => *read.insert((octets(self.units)?, self.chosen()?)),
                    };
                    // [GR9] (RULES.md D1188) As `of`, the subject read
                    // where it lies, and nothing put of a null result.
                    let counted = Subject::of_known(subject, octets, ascii.as_mut().map(|runs| runs.of(texts, n)));
                    match (counted.start(self.start)?, chosen) {
                        (None, _) | (_, Chosen::Null) => false,
                        (Some(_), Chosen::Itself) => {
                            made.push_str(subject);
                            true
                        }
                        (Some(at), Chosen::Of(which)) => {
                            (job.at, job.which) = (at, which);
                            job.put(&counted.body, &mut made)?;
                            true
                        }
                    }
                }
                None => false,
            });
            ends.push(made.len());
        }
        Ok((Texts::new(made, ends, None), given))
    }
}

/// \[DESIGN\] (RULES.md D4034) The first `count` strings of `texts` in
/// order, None of a null or of one past its end. Of strings lying one after
/// another, each is cut where the last ended, so each end is read once.
fn each_text(texts: &Texts, count: usize) -> impl Iterator<Item = Option<&str>> + '_ {
    let mut from = 0_usize;
    (0..count).map(move |n| {
        if texts.coded.is_some() {
            return texts.get(n);
        }
        let to = texts.ends.get(n).copied();
        let text = to.and_then(|to| texts.text.get(from..to)).filter(|_| !texts.is_null(n));
        from = to.unwrap_or(from);
        text
    })
}

/// Which matches are replaced.
#[derive(Clone, Copy)]
enum Which {
    /// Each \[GR9b iv 2 B\].
    All,
    /// The one of this occurrence, from 1 \[GR9b iv 2 A III\].
    Nth(usize),
}

/// What a TRANSLATE_REGEX replaces, and with what.
struct Job<'a, 'r> {
    searcher: &'a mut Searcher<'r>,
    at: usize,
    which: Which,
    replacement: &'a str,
    /// The replacement read, once a match is met.
    with: &'a mut Option<Replacement>,
    /// The match being replaced, its memory used for each in turn.
    found: &'a mut Captures,
}

/// Where a TRANSLATE_REGEX puts what it makes, in order.
trait Out {
    /// Puts characters of the replacement.
    fn text(&mut self, t: &str) -> Result<()>;
    /// Puts what lies from position `from` to position `to` of the subject.
    fn span(&mut self, from: usize, to: usize) -> Result<()>;
}

impl Job<'_, '_> {
    /// Puts after `out` the character string `body` with the matches
    /// chosen replaced, if what is put is no longer than the longest
    /// string.
    ///
    /// # Errors
    ///
    /// SQLSTATE 22001 if it is longer (IL047). Otherwise as `run`.
    fn put(&mut self, body: &Body<'_>, out: &mut String) -> Result<()> {
        let from = out.len();
        match body {
            Body::Chars(chars) => self.run(chars.as_slice(), &mut Chars { chars, out })?,
            Body::Ascii(ascii) => self.run(ascii, &mut Octets { text: ascii.span(0, ascii.len()), out })?,
            Body::Utf8(utf8) => self.run(utf8, &mut Octets { text: utf8.text(), out })?,
            Body::Lob(_) => return fail(Code::Api, "[DESIGN] a character large object's TRANSLATE_REGEX is made as one, not as a string"),
        }
        within_most(out.get(from..).unwrap_or_default())
    }

    /// [GR9b iv 2 A III, iv 2 B] Puts on `out` `text` with the matches chosen
    /// replaced, front to back, which gives what replacing them from the
    /// last does, as they do not overlap.
    fn run<T: Text + ?Sized, O: Out>(&mut self, text: &T, out: &mut O) -> Result<()> {
        let mut done = 0_usize;
        match self.which {
            Which::All => {
                // Each match is found before it is replaced, as replacing one searches within it.
                let mut at = self.at;
                // Once a match is replaced, the pattern is known to match no
                // zero-length string (`Regex::replacement`). So no match
                // begins at the subject's end, and none is searched for
                // there. Such a search of each subject would also tell the
                // searcher that half its searches find nothing (RULES.md
                // D1188).
                while at < text.len() || (at == text.len() && self.with.is_none()) {
                    // Its groups are read where the matcher left them
                    // (RULES.md D1347).
                    if !self.searcher.find(text, at)? {
                        break;
                    }
                    let (start, end) = self.searcher.kept().group(0).unwrap_or((at, at));
                    at = end.max(text.after(start));
                    self.replaced(text, &mut done, out, false)?;
                }
            }
            Which::Nth(n) => {
                if let Some(mv) = self.searcher.nth_in(text, self.at, n)? {
                    *self.found = mv;
                    self.replaced(text, &mut done, out, true)?;
                }
            }
        }
        out.span(done, text.len())
    }

    /// [§9.29] Puts on `out` what is between the last match and the one
    /// found, and that one replaced as fn:replace replaces that match
    /// alone, the replacement read at the first match, and `done` moved
    /// past it.
    ///
    /// # Errors
    ///
    /// SQLSTATE 2201U if it matched no characters \[GR3\].
    fn replaced<T: Text + ?Sized, O: Out>(&mut self, text: &T, done: &mut usize, out: &mut O, captured: bool) -> Result<()> {
        let mv = if captured { Found::Captured(&*self.found) } else { Found::Kept(self.searcher.kept()) };
        let Some((start, end)) = mv.group(0).filter(|(start, end)| end > start) else {
            return Err(zero_length("a match of the pattern is of no characters"));
        };
        if self.with.is_none() {
            *self.with = Some(self.searcher.regex().replacement(self.replacement)?);
        }
        let Some(with) = self.with.as_ref() else { return Ok(()) };
        // A match of the whole subject replaced by one group's reference
        // is that group's span (RULES.md D1346).
        if let Some(group) = with.group_alone().filter(|_| start == 0 && end == text.len()) {
            *done = end;
            return mv.group(group).filter(|(a, b)| b > a).map_or(Ok(()), |(a, b)| out.span(a, b));
        }
        out.span(*done, start)?;
        let put = |piece: Emit<'_>| match piece {
            Emit::Text(t) => out.text(t),
            Emit::Span(a, b) => out.span(a, b),
        };
        *done = end;
        // The match searched again as a string of its own only where that
        // may find other groups (RULES.md D1188).
        if self.searcher.regex().matches_alone(text.len(), (start, end)) {
            return with.of_match(&mv, put);
        }
        self.searcher.replace_in(text, (start, end), with, put)
    }
}

/// The match being replaced. It is read where the searcher's matcher left
/// it, or it is the one found of an occurrence, copied out.
enum Found<'k> {
    Kept(Kept<'k>),
    Captured(&'k Captures),
}

impl Groups for Found<'_> {
    fn group(&self, group: usize) -> Option<(usize, usize)> {
        match self {
            Found::Kept(kept) => kept.group(group),
            Found::Captured(captures) => captures.get(group),
        }
    }
}

/// \[DESIGN\] (RULES.md D1347) Of the strings of a vector of texts one
/// after another, whether each is of ASCII alone, read once for them all.
/// It keeps where the next octet that is no character of ASCII lies, at or
/// after the string asked of last.
struct AsciiRuns {
    next: Option<usize>,
}

impl AsciiRuns {
    /// Of `texts`, if its strings lie one after another. None of codes.
    fn of_vector(texts: &Texts) -> Option<AsciiRuns> {
        texts.coded.is_none().then_some(AsciiRuns { next: None })
    }

    /// Whether string `n` of `texts`, asked of after the strings before it,
    /// is of ASCII alone. It is so if the next octet past ASCII from its
    /// start lies at its end or after.
    fn of(&mut self, texts: &Texts, n: usize) -> bool {
        let start = n.checked_sub(1).and_then(|before| texts.ends.get(before)).copied().unwrap_or(0);
        let end = texts.ends.get(n).copied().unwrap_or(start);
        let next = match self.next.filter(|&next| next >= start) {
            Some(next) => next,
            None => first_past_ascii(texts.text.as_bytes(), start),
        };
        self.next = Some(next);
        next >= end
    }
}

/// A result made as a string.
struct Chars<'a> {
    chars: &'a [char],
    out: &'a mut String,
}

impl Out for Chars<'_> {
    fn text(&mut self, t: &str) -> Result<()> {
        self.out.push_str(t);
        Ok(())
    }
    fn span(&mut self, from: usize, to: usize) -> Result<()> {
        self.out.extend(self.chars.get(from..to).unwrap_or_default());
        Ok(())
    }
}

/// A result made as a string, of a subject read where it lies, whose
/// positions are its octets (RULES.md D1188, D1189). What lies between
/// two is copied as it is, no character of it read.
struct Octets<'a> {
    text: &'a str,
    out: &'a mut String,
}

impl Out for Octets<'_> {
    fn text(&mut self, t: &str) -> Result<()> {
        self.out.push_str(t);
        Ok(())
    }
    fn span(&mut self, from: usize, to: usize) -> Result<()> {
        self.out.push_str(self.text.get(from..to).unwrap_or_default());
        Ok(())
    }
}

/// A result made as a character large object. A long span of the subject
/// is taken as a slice of it, copying none of its octets. A short one is
/// copied, so the result has few parts.
struct Built<'a, 's> {
    text: &'a LobText<'a>,
    builder: LobBuilder<'s>,
    chars: u64,
}

impl Built<'_, '_> {
    /// Counts `n` characters more, if the result stays within the longest
    /// large object.
    ///
    /// # Errors
    ///
    /// SQLSTATE 22001 if it would not (IL047).
    fn count(&mut self, n: usize) -> Result<()> {
        self.chars = self.chars.saturating_add(u64::try_from(n).unwrap_or(u64::MAX));
        if self.chars <= MAX_LOB_LENGTH {
            return Ok(());
        }
        fail_with(
            Code::Data,
            SqlState::STRING_DATA_RIGHT_TRUNCATION,
            format!("[ISO/IEC 9075-2:2023 §6.33 SR12f i 2 B] TRANSLATE_REGEX of a large object is longer than {MAX_LOB_LENGTH} characters"),
        )
    }
}

impl Out for Built<'_, '_> {
    fn text(&mut self, t: &str) -> Result<()> {
        self.count(t.chars().count())?;
        self.builder.push_str(t)
    }
    fn span(&mut self, from: usize, to: usize) -> Result<()> {
        let n = to.saturating_sub(from);
        self.count(n)?;
        if n >= SLICED_CHARS {
            return self.builder.push_lob(&slice(self.text.lob(), from, to)?);
        }
        let mut copied = String::new();
        for at in from..to {
            copied.extend(self.text.at(at)?);
        }
        self.builder.push_str(&copied)
    }
}

/// Whether `made`, a string a TRANSLATE_REGEX made, is no longer than the
/// longest string.
///
/// # Errors
///
/// SQLSTATE 22001 if it is longer (IL047).
fn within_most(made: &str) -> Result<()> {
    // Its octets are at least its characters, so few octets need no count.
    let within = |n: usize| u32::try_from(n).is_ok_and(|n| n <= TRANSLATED_LENGTH);
    if within(made.len()) {
        return Ok(());
    }
    let n = made.chars().count();
    if within(n) {
        return Ok(());
    }
    fail_with(
        Code::Data,
        SqlState::STRING_DATA_RIGHT_TRUNCATION,
        format!("[ISO/IEC 9075-2:2023 §6.33 SR12f i 2] TRANSLATE_REGEX of {n} characters is longer than {TRANSLATED_LENGTH}"),
    )
}

#[cfg(test)]
mod tests;
