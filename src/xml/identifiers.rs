//! [ISO/IEC 9075-14:2006 draft §9.1 to §9.3] SQL identifiers mapped to
//! XML Names and back. Each character an XML Name cannot hold is written
//! `_xHHHH_`, or `_xHHHHHH_` beyond the Basic Multilingual Plane, and such
//! an escape is read back as its character.
//!
//! SQL_TEXT is Unicode here, so the implementation-defined mappings of
//! SQL_TEXT to Unicode and back [§9.1 GR3, §9.3 GR4] are the identity,
//! and no character is unmappable [§9.1 GR4a, §9.3 GR4]. turborel
//! supports Feature X211, so a character is escaped if it is no XML 1.1
//! name character [§9.1 GR4e].

use super::chars::{COLON, Version, is_name_char, is_name_start};
use crate::error::Result;
use crate::regex::unicode::Table;

/// [§9.1 GR2] The escape variant of a mapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Escape {
    /// Partially escaped, so a colon after the first character is kept.
    Partial,
    /// Fully escaped, so every colon, and a leading `xml` in any case, is
    /// escaped.
    Full,
}

/// [§9.1 GR4e ii] The last code of the Basic Multilingual Plane.
const LAST_BMP: u32 = 0xFFFF;
/// The hexits of an escape within it.
const BMP_HEXITS: usize = 4;
/// The hexits of one beyond it.
const WIDE_HEXITS: usize = 6;
/// The characters of an escape around its hexits, `_x` and `_`.
const ESCAPE_MARKS: usize = 3;
/// The base of hexits.
const HEX: u32 = 16;
/// [§9.1 GR4d] What a fully escaped name may not begin with, in any case.
const XML: &str = "xml";

/// The escape of the character of code `code` [§9.1 GR4e ii], of four
/// uppercase hexits within the Basic Multilingual Plane, else of six.
fn escaped(code: u32) -> String {
    let width = if code <= LAST_BMP { BMP_HEXITS } else { WIDE_HEXITS };
    format!("_x{code:0width$X}_")
}

/// [§9.1] The XML Name the SQL identifier `identifier` maps to, by the
/// escape variant `variant`.
#[must_use]
pub fn name_of(identifier: &str, variant: Escape) -> String {
    let chars: Vec<char> = identifier.chars().collect();
    let leading_xml = chars.len() >= XML.len() && chars.iter().take(XML.len()).collect::<String>().eq_ignore_ascii_case(XML);
    let mut name = String::new();
    for (i, &c) in chars.iter().enumerate() {
        let next = chars.get(i.saturating_add(1)).copied();
        let piece = if c == COLON {
            // [GR4b] A colon, escaped first or fully escaped.
            if i == 0 || variant == Escape::Full { escaped(u32::from(c)) } else { c.to_string() }
        } else if c == '_' && next == Some('x') {
            // [GR4c] An underscore before a lowercase x, which reads as
            // an escape.
            escaped(u32::from(c))
        } else if variant == Escape::Full && i == 0 && leading_xml {
            // [GR4d] The x of a leading `xml`, fully escaped.
            escaped(u32::from(c))
        } else if !is_name_char(Version::V11, c) || (i == 0 && !is_name_start(Version::V11, c)) {
            // [GR4e] A character no name holds, or no name begins with.
            escaped(u32::from(c))
        } else {
            // [GR4f] Any other, as it is.
            c.to_string()
        };
        name.push_str(&piece);
    }
    name
}

/// [§9.2] The XML Name the multi-part SQL name `parts` maps to. Each part
/// is mapped fully escaped \[GR3\] with its periods escaped \[GR2\], and the
/// parts are joined by periods \[GR4\].
#[must_use]
pub fn name_of_parts(parts: &[&str]) -> String {
    let mapped: Vec<String> = parts.iter().map(|part| name_of(part, Escape::Full).replace('.', &escaped(u32::from('.')))).collect();
    mapped.join(".")
}

/// The character the escape at the start of `rest`, `_x` then `digits`
/// hexits then `_`, stands for, if it is one of an assigned character
/// [§9.3 GR2a i, GR2b i], and how many characters the escape is.
fn unescaped(rest: &[char], digits: usize, table: &Table) -> Option<(char, usize)> {
    let width = digits.checked_add(ESCAPE_MARKS)?;
    let escape = rest.get(..width)?;
    let [first, second, hexits @ .., last] = escape else { return None };
    if *first != '_' || *second != 'x' || *last != '_' || !hexits.iter().all(char::is_ascii_hexdigit) {
        return None;
    }
    let code = u32::from_str_radix(&hexits.iter().collect::<String>(), HEX).ok()?;
    let c = char::from_u32(code)?;
    table.assigned(c).then_some((c, width))
}

/// [§9.3] The SQL identifier the XML Name `name` maps to. Each escape
/// `_xHHHH_` or `_xHHHHHH_` of an assigned character [GR2a i, GR2b i] is
/// read as that character, and every other character as it is \[GR2c\].
/// \[GR2a ii, GR2b ii\] It is implementation-defined what an escape of a
/// code point that is no assigned character maps to, and here it is kept
/// as it is written.
///
/// # Errors
///
/// SQLCODE -916 if the table of Unicode characters that tells which are
/// assigned is damaged.
pub fn identifier_of(name: &str) -> Result<String> {
    let table = Table::read()?;
    let chars: Vec<char> = name.chars().collect();
    let mut identifier = String::new();
    let mut at = 0_usize;
    while let Some(&c) = chars.get(at) {
        let rest = chars.get(at..).unwrap_or_default();
        let read = unescaped(rest, BMP_HEXITS, &table).or_else(|| unescaped(rest, WIDE_HEXITS, &table));
        let (character, width) = read.unwrap_or((c, 1));
        identifier.push(character);
        at = at.saturating_add(width);
    }
    Ok(identifier)
}

/// [§9.3 GR5] The `<delimited identifier>` `"SQLI"` of the identifier
/// `identifier`, SQLI, in double quotes. Each double quote it holds is
/// written as a `<doublequote symbol>` [ISO/IEC 9075:1992 §5.2].
#[must_use]
pub fn delimited(identifier: &str) -> String {
    format!("\"{}\"", identifier.replace('"', "\"\""))
}

#[cfg(test)]
mod tests;
