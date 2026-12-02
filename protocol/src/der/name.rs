//! \[DESIGN\] A certificate's subject, a distinguished name [RFC 5280
//! §4.1.2.6], read from its DER. Its one common name is what the server's
//! mechanism `certificate` maps to a user (RULES.md D43). The whole name is
//! written as text as RFC 4514 §2 writes it, for a person to read whom a
//! certificate names. The last relative distinguished name comes first,
//! each separated by a comma, and the attributes of one by a plus sign
//! [RFC 4514 §2.1, §2.2]. An attribute of a type RFC 4514 §3 lists is
//! written by its short name, and another by its object identifier in
//! dotted decimal [RFC 4514 §2.3]. A value in a string type of UTF-8 is
//! written with the characters §2.4 names escaped, and any other value as
//! a number sign and the hexadecimal of its DER [RFC 4514 §2.4].
//!
//! ```text
//! Name  SEQUENCE OF SET OF SEQUENCE { type OID, value ANY }
//! ```

use std::fmt::Write;

use super::{OID, SEQUENCE, element, expect};

/// \[DESIGN\] DER's tag of a SET [X.690 §8.11], constructed.
pub(super) const SET: u8 = 0x31;
/// \[DESIGN\] The DER of id-at-commonName, 2.5.4.3 [RFC 5280 Appendix A.1],
/// as its body without tag and length.
pub(super) const COMMON_NAME: &[u8] = &[0x55, 0x04, 0x03];
/// \[DESIGN\] The string tags a value is read as text in [RFC 5280
/// §4.1.2.4]. They are UTF8String, PrintableString and IA5String, each of
/// UTF-8.
const STRINGS: &[u8] = &[0x0c, 0x13, 0x16];
/// \[DESIGN\] The short names RFC 4514 §3 has every implementation know,
/// each with the DER body of its attribute type's object identifier.
const SHORT_NAMES: [(&[u8], &str); 9] = [
    (COMMON_NAME, "CN"),
    (&[0x55, 0x04, 0x07], "L"),
    (&[0x55, 0x04, 0x08], "ST"),
    (&[0x55, 0x04, 0x0a], "O"),
    (&[0x55, 0x04, 0x0b], "OU"),
    (&[0x55, 0x04, 0x06], "C"),
    (&[0x55, 0x04, 0x09], "STREET"),
    (&[0x09, 0x92, 0x26, 0x89, 0x93, 0xf2, 0x2c, 0x64, 0x01, 0x19], "DC"),
    (&[0x09, 0x92, 0x26, 0x89, 0x93, 0xf2, 0x2c, 0x64, 0x01, 0x01], "UID"),
];
/// \[DESIGN\] The characters RFC 4514 §2.4 escapes wherever they are, each
/// by a backslash.
const ESCAPED: &[char] = &['"', '+', ',', ';', '<', '>', '\\'];
/// \[DESIGN\] The characters RFC 4514 §2.4 escapes at a value's start, a
/// space and a number sign, and at its end, a space.
const LEADING: &[char] = &[' ', '#'];
/// See `LEADING`.
const TRAILING: char = ' ';
/// \[DESIGN\] How RFC 4514 §2.4 writes the null character, as the
/// hexadecimal of its octet.
const NULL_ESCAPED: &str = "\\00";
/// \[DESIGN\] X.690 §8.19.4. The first subidentifier of an object
/// identifier is its first arc times 40 plus its second, the first arc 2
/// taking all from 80 on.
const ARC_SPAN: u64 = 40;
/// See `ARC_SPAN`. The highest first arc.
const LAST_FIRST_ARC: u64 = 2;
/// \[DESIGN\] X.690 §8.19.2. A subidentifier is written in base 128, its
/// high bit set in each octet but the last.
const MORE: u8 = 0x80;
/// See `MORE`. The bits of each octet the subidentifier's value is in.
const SEVEN_BITS: u32 = 7;

/// An attribute of a name, its type's object identifier, its value's tag
/// and body, and its value's whole DER.
type Attribute<'a> = (&'a [u8], u8, &'a [u8], &'a [u8]);

/// Each attribute of the name whose body is `name`, the relative
/// distinguished names in turn, each with its attributes.
fn attributes(mut name: &[u8]) -> Option<Vec<Vec<Attribute<'_>>>> {
    let mut found = Vec::new();
    while !name.is_empty() {
        let (mut set, rest) = expect(name, SET)?;
        name = rest;
        let mut relative = Vec::new();
        while !set.is_empty() {
            let (attribute, after) = expect(set, SEQUENCE)?;
            set = after;
            let (kind, value) = expect(attribute, OID)?;
            let (tag, text, left) = element(value)?;
            let whole = value.get(..value.len().checked_sub(left.len())?)?;
            relative.push((kind, tag, text, whole));
        }
        found.push(relative);
    }
    Some(found)
}

/// The one common name of the name whose body is `name`, if it has exactly
/// one, in a string type of UTF-8. It is none if it has none or more, or
/// `name` is no name.
pub(super) fn common_name(name: &[u8]) -> Option<String> {
    let all = attributes(name)?;
    let names: Vec<&[u8]> =
        all.iter().flatten().filter(|(kind, tag, _, _)| *kind == COMMON_NAME && STRINGS.contains(tag)).map(|a| a.2).collect();
    let [one] = names.as_slice() else { return None };
    String::from_utf8(one.to_vec()).ok()
}

/// The name whose body is `name` written as RFC 4514 §2 writes it, none if
/// `name` is no name.
pub(super) fn text(name: &[u8]) -> Option<String> {
    let all = attributes(name)?;
    let mut written = Vec::with_capacity(all.len());
    for relative in all.iter().rev() {
        let parts: Vec<String> = relative.iter().map(|a| attribute(*a)).collect::<Option<_>>()?;
        written.push(parts.join("+"));
    }
    Some(written.join(","))
}

/// One attribute written as RFC 4514 §2.3 and §2.4 write it.
fn attribute((kind, tag, body, whole): Attribute<'_>) -> Option<String> {
    let short = SHORT_NAMES.iter().find(|(oid, _)| *oid == kind).map(|(_, name)| *name);
    let Some(short) = short else { return Some(format!("{}={}", dotted(kind)?, hex(whole))) };
    let utf8 = if STRINGS.contains(&tag) { std::str::from_utf8(body).ok() } else { None };
    Some(match utf8 {
        Some(value) => format!("{short}={}", escaped(value)),
        None => format!("{short}={}", hex(whole)),
    })
}

/// `bytes` as RFC 4514 §2.4's hexstring, a number sign and two hexadecimal
/// digits an octet.
fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::from("#"), |mut out, b| {
        // Writing to a String cannot fail.
        let _ = write!(out, "{b:02x}");
        out
    })
}

/// `value` with the characters RFC 4514 §2.4 names escaped.
fn escaped(value: &str) -> String {
    let last = value.chars().count().saturating_sub(1);
    let mut out = String::with_capacity(value.len());
    for (at, c) in value.chars().enumerate() {
        if c == '\0' {
            out.push_str(NULL_ESCAPED);
            continue;
        }
        let edge = (at == 0 && LEADING.contains(&c)) || (at == last && c == TRAILING);
        if edge || ESCAPED.contains(&c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// The object identifier whose DER body is `oid` in dotted decimal [RFC
/// 4512 §1.4 numericoid], none if a subidentifier is cut short or too long.
fn dotted(oid: &[u8]) -> Option<String> {
    let mut arcs: Vec<u64> = Vec::new();
    let mut value = 0_u64;
    for b in oid {
        value = value.checked_mul(1_u64.checked_shl(SEVEN_BITS)?)?.checked_add(u64::from(b & !MORE))?;
        if b & MORE == 0 {
            arcs.push(value);
            value = 0;
        }
    }
    let first = *arcs.first()?;
    if oid.last().is_none_or(|b| b & MORE != 0) {
        return None;
    }
    let top = first.checked_div(ARC_SPAN)?.min(LAST_FIRST_ARC);
    let second = first.checked_sub(top.checked_mul(ARC_SPAN)?)?;
    let rest = arcs.iter().skip(1).map(u64::to_string);
    Some([top.to_string(), second.to_string()].into_iter().chain(rest).collect::<Vec<_>>().join("."))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The DER of `tag` around `body`, its length in the short form.
    fn tlv(tag: u8, body: &[u8]) -> Vec<u8> {
        [&[tag, u8::try_from(body.len()).unwrap()][..], body].concat()
    }

    /// An attribute to write, its type, its value's tag and its value.
    type Written<'a> = (&'a [u8], u8, &'a [u8]);

    /// A name's body, each relative distinguished name of the attributes
    /// given.
    fn name(relatives: &[&[Written<'_>]]) -> Vec<u8> {
        relatives
            .iter()
            .flat_map(|r| {
                let set: Vec<u8> =
                    r.iter().flat_map(|(oid, tag, value)| tlv(SEQUENCE, &[tlv(OID, oid), tlv(*tag, value)].concat())).collect();
                tlv(SET, &set)
            })
            .collect()
    }

    const ORG: &[u8] = &[0x55, 0x04, 0x0a];
    const COUNTRY: &[u8] = &[0x55, 0x04, 0x06];

    /// Verifies: [DESIGN] RFC 4514 §2.1, §2.2, §2.3. A name is written last
    /// relative distinguished name first, separated by commas, a
    /// multi-valued one's attributes by a plus sign, each type of §3's table
    /// by its short name, DC and UID among them. An empty name is empty.
    #[test]
    fn a_name_is_written_last_first_by_short_names() {
        let dc = SHORT_NAMES[7].0;
        let uid = SHORT_NAMES[8].0;
        let der = name(&[&[(COUNTRY, 0x13, b"NZ")], &[(ORG, 0x0c, b"Example")], &[(COMMON_NAME, 0x0c, b"ann"), (uid, 0x0c, b"7")]]);
        assert_eq!(text(&der).as_deref(), Some("CN=ann+UID=7,O=Example,C=NZ"));
        assert_eq!(text(&name(&[&[(dc, 0x16, b"org")], &[(dc, 0x16, b"example")]])).as_deref(), Some("DC=example,DC=org"));
        assert_eq!(text(&[]).as_deref(), Some(""));
    }

    /// Verifies: [DESIGN] RFC 4514 §2.3, §2.4. A type not in §3's table is
    /// written in dotted decimal, its value as a number sign and the
    /// hexadecimal of its DER. So is a known type's value of a string type
    /// not UTF-8, a BMPString here. The first arc of a dotted identifier is
    /// 0, 1 or 2 as X.690 §8.19.4 packs it.
    #[test]
    fn other_types_and_values_are_written_in_hexadecimal() {
        let email: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x01];
        let der = name(&[&[(email, 0x16, b"a@b")]]);
        assert_eq!(text(&der).as_deref(), Some("1.2.840.113549.1.9.1=#1603614062"));
        assert_eq!(text(&name(&[&[(COMMON_NAME, 0x1e, &[0, 0x61])]])).as_deref(), Some("CN=#1e020061"));
        assert_eq!(dotted(&[0x09, 0x92, 0x26]).as_deref(), Some("0.9.2342"));
        assert_eq!(dotted(&[0x88, 0x37, 0x03]).as_deref(), Some("2.999.3"));
        assert_eq!(dotted(&[0x2a, 0x86]), None, "cut short");
        assert_eq!(dotted(&[]), None);
    }

    /// Verifies: [DESIGN] RFC 4514 §2.4. The characters `"+,;<>\` are
    /// escaped wherever they are, a space or number sign at the start, a
    /// space at the end, and the null character as `\00`. Others, `=` and a
    /// space within, are not.
    #[test]
    fn special_characters_are_escaped() {
        let written = |value: &str| text(&name(&[&[(COMMON_NAME, 0x0c, value.as_bytes())]])).unwrap();
        assert_eq!(written("a,b+c\"d;e<f>g\\h"), "CN=a\\,b\\+c\\\"d\\;e\\<f\\>g\\\\h");
        assert_eq!(written(" #a b "), "CN=\\ #a b\\ ");
        assert_eq!(written("#x"), "CN=\\#x");
        assert_eq!(written("a\0b=c"), "CN=a\\00b=c");
        assert_eq!(written(" "), "CN=\\ ");
    }

    /// Verifies: [DESIGN] RULES.md D43, R-ERR-1. The one common name is read
    /// in UTF8String, PrintableString or IA5String, and none with no common
    /// name, two, one in another string type or one not UTF-8. A name cut
    /// short at any byte gives no text and no common name, and never a
    /// panic.
    #[test]
    fn the_one_common_name_is_read_and_malformed_names_give_none() {
        assert_eq!(common_name(&name(&[&[(ORG, 0x0c, b"Example")], &[(COMMON_NAME, 0x13, b"BOB")]])).as_deref(), Some("BOB"));
        assert_eq!(common_name(&name(&[&[(ORG, 0x0c, b"Example")]])), None);
        assert_eq!(common_name(&name(&[&[(COMMON_NAME, 0x0c, b"a")], &[(COMMON_NAME, 0x0c, b"b")]])), None);
        assert_eq!(common_name(&name(&[&[(COMMON_NAME, 0x1e, b"a")]])), None);
        assert_eq!(common_name(&name(&[&[(COMMON_NAME, 0x0c, &[0xff])]])), None);
        let whole = name(&[&[(COMMON_NAME, 0x0c, b"ann"), (ORG, 0x0c, b"Example")]]);
        for cut in 1..whole.len() {
            assert_eq!(text(&whole[..cut]), None, "cut at {cut}");
            assert_eq!(common_name(&whole[..cut]), None, "cut at {cut}");
        }
        let mut not_sequence = whole.clone();
        not_sequence[2] = SET;
        assert_eq!(text(&not_sequence), None);
    }
}
