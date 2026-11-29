//! [ISO/IEC 9075-2:2023 §6.32, §6.33] The string operations on large
//! objects that read or make one (RULES.md D79). An operand is made a large
//! object of its family. A concatenation is cut to the longest large
//! object. SUBSTRING takes octets of a character large object. UPPER and
//! LOWER are made a chunk at a time. The characters before an octet are
//! counted.

use crate::error::{Code, Result, SqlState, fail, fail_with};
use crate::value::Value;
use crate::value::lob::{CHUNK_OCTETS, Lob, LobBuilder, LobKind, MAX_LOB_LENGTH, TempLobs, broken};

/// Whether `b` begins a UTF-8 character.
fn begins(b: u8) -> bool {
    b & 0xC0 != 0x80
}

/// `v`, a string of the family of `kind`, as a large object of it. None if
/// it is null.
///
/// # Errors
///
/// SQLCODE -910 if it is a string of the other family or no string.
pub(crate) fn as_large(v: &Value, kind: LobKind) -> Result<Option<Lob>> {
    let other = || fail(Code::Api, "[DESIGN] a string function was given a string of another family than its large object's");
    match (v, kind) {
        (Value::Null, _) => Ok(None),
        (Value::Lob(l), _) => {
            if l.kind() == kind {
                Ok(Some(l.clone()))
            } else {
                other()
            }
        }
        (Value::Char(s), LobKind::Character) => Ok(Some(Lob::of_text(s))),
        (Value::Binary(b), LobKind::Binary) => Ok(Some(Lob::of_octets(b.bytes()))),
        (
            Value::Char(_)
            | Value::Binary(_)
            | Value::Exact(_)
            | Value::Approx(_)
            | Value::DecFloat(_)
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
            | Value::Xml(_),
            _,
        ) => other(),
    }
}

/// [ISO/IEC 9075-2:2023 §6.32 GR2b ii 3A, GR3b i] `joined`, the operands
/// of `||` joined, if it is no longer than `most` characters or octets.
/// Else its first `most`, if what is past them is all padding. The padding
/// of a character large object is the space, the `<truncating whitespace>`
/// (IV074). That of a binary one is X'00'.
///
/// # Errors
///
/// SQLSTATE 22001 if anything else is past them. Otherwise as reading a
/// chunk fails.
pub(crate) fn within(joined: Lob, most: u64) -> Result<Lob> {
    if joined.chars() <= most {
        return Ok(joined);
    }
    let (pad, rule) = match joined.kind() {
        LobKind::Character => (b' ', "§6.32 GR2b ii 3A III"),
        LobKind::Binary => (0_u8, "§6.32 GR3b i 3"),
    };
    let from = joined.reader().octet_of_char(most)?;
    let padding = joined.reader().each(from, joined.octets(), &mut |piece| Ok(piece.iter().all(|&b| b == pad)))?;
    if !padding {
        return fail_with(
            Code::Data,
            SqlState::STRING_DATA_RIGHT_TRUNCATION,
            format!("[ISO/IEC 9075-2:2023 {rule}] || of {} is longer than {most}", joined.chars()),
        );
    }
    joined.slice_chars(0, most)
}

/// The value of `||` of `a` and `b`, of the family of `kind`, either of
/// them a large object. It is null if either is \[GR2b i, GR3a\].
///
/// # Errors
///
/// As `within`.
pub(crate) fn concatenation(a: &Value, b: &Value, kind: LobKind) -> Result<Value> {
    let (Some(x), Some(y)) = (as_large(a, kind)?, as_large(b, kind)?) else { return Ok(Value::Null) };
    Ok(Value::Lob(within(x.concat(&y), MAX_LOB_LENGTH)?))
}

/// The characters of `lob` before octet `octet`. Of a binary large object
/// they are its octets.
///
/// # Errors
///
/// As reading a chunk fails.
pub(crate) fn chars_before(lob: &Lob, octet: u64) -> Result<u64> {
    if lob.kind() == LobKind::Binary {
        return Ok(octet);
    }
    let mut count = 0_u64;
    lob.reader().each(0, octet, &mut |piece| {
        count = count.saturating_add(begun(piece));
        Ok(true)
    })?;
    Ok(count)
}

/// The characters of UTF-8 octets `piece` that begin in it.
fn begun(piece: &[u8]) -> u64 {
    u64::try_from(piece.iter().filter(|&&b| begins(b)).count()).unwrap_or(u64::MAX)
}

/// The characters of `lob`, a character large object, begun before octet
/// `from` and before octet `to`, counted in one read of its octets before
/// the later of them.
///
/// # Errors
///
/// As reading a chunk fails.
fn begun_before(lob: &Lob, (from, to): (u64, u64)) -> Result<(u64, u64)> {
    let (mut before_from, mut before_to, mut at) = (0_u64, 0_u64, 0_u64);
    lob.reader().each(0, from.max(to), &mut |piece| {
        // The characters begun in the piece before `edge`, which may lie
        // past it. The cut is at most the piece's length, so it is there.
        let ahead = |edge: u64| {
            let cut = usize::try_from(edge.saturating_sub(at)).map_or(piece.len(), |k| k.min(piece.len()));
            piece.get(..cut).map_or(0, begun)
        };
        before_from = before_from.saturating_add(ahead(from));
        before_to = before_to.saturating_add(ahead(to));
        at = at.saturating_add(u64::try_from(piece.len()).unwrap_or(u64::MAX));
        Ok(true)
    })?;
    Ok((before_from, before_to))
}

/// [ISO/IEC 9075-2:2023 §6.33 GR3a] The characters of `lob`, a character
/// large object, whose octets lie wholly within octets `from` to `to`,
/// from 0, end excluded. A character cut by either end is not taken
/// (UV074), as of a character string.
///
/// # Errors
///
/// As reading a chunk fails.
pub(crate) fn within_octets(lob: &Lob, from: u64, to: u64) -> Result<Lob> {
    let mut reader = lob.reader();
    // The characters begun before `from` are not taken, one cut by it
    // among them; nor is one begun before `to` and cut by it.
    let (first, before_to) = begun_before(lob, (from, to))?;
    let end = before_to.saturating_sub(u64::from(!starts_at(&mut reader, to)?));
    lob.slice_chars(first, end.saturating_sub(first))
}

/// Whether a character begins at octet `at` of the value `reader` reads,
/// or `at` is its end.
fn starts_at(reader: &mut crate::value::lob::LobReader<'_>, at: u64) -> Result<bool> {
    Ok(reader.read(at, 1)?.first().is_none_or(|&b| begins(b)))
}

/// [ISO/IEC 9075-2:2023 §6.33 GR7] `lob`, a character large object, with
/// each simple Latin letter made upper case if `upper`, else lower case,
/// as of a character string. It is written a chunk at a time, to `temp`
/// if it is longer than one.
///
/// # Errors
///
/// As reading or writing a chunk fails. SQLCODE -900 if it is longer than
/// a chunk and no temporary store is given.
pub(crate) fn fold(lob: &Lob, upper: bool, temp: Option<&dyn TempLobs>) -> Result<Lob> {
    let mut built = LobBuilder::new(LobKind::Character, temp);
    let mut folded = Vec::with_capacity(CHUNK_OCTETS.min(usize::try_from(lob.octets()).unwrap_or(CHUNK_OCTETS)));
    lob.reader().each(0, lob.octets(), &mut |piece| {
        // An ASCII letter is one octet, and no octet of another character
        // is an ASCII one. So a piece folds alone, wherever it is cut.
        folded.clear();
        folded.extend(piece.iter().map(|b| if upper { b.to_ascii_uppercase() } else { b.to_ascii_lowercase() }));
        built.push_bytes(&folded)?;
        Ok(true)
    })?;
    let made = built.finish()?;
    if made.octets() != lob.octets() {
        return Err(broken("a folded large object is not of its source's length"));
    }
    Ok(made)
}
