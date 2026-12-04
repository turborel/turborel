//! \[DESIGN\] A certificate's subject and validity, read from its DER by
//! walking its fields to theirs [RFC 5280 §4.1]. The server reads the
//! subject's one common name to map a certificate to a user (RULES.md D43).
//! A client reads the whole subject and the validity of the certificate it
//! will present, to show whom it signs in as and until when, and to refuse
//! one expired before connecting (RULES.md D2561). Only the lengths and
//! tags of DER are read [ITU-T X.690 §8.1], and the times by their profile
//! (`time.rs`). The certificate is one TLS verifies or one the client's
//! own key is checked against, so nothing else of it is checked here.
//!
//! ```text
//! Certificate     SEQUENCE { tbsCertificate, signatureAlgorithm, signature }
//! tbsCertificate  SEQUENCE { [0] version OPTIONAL, serialNumber INTEGER,
//!                            signature SEQUENCE, issuer Name, validity Validity,
//!                            subject Name, ... }
//! Validity        SEQUENCE { notBefore Time, notAfter Time }
//! ```

use super::name;
use super::time::{Time, time};
use super::{SEQUENCE, element, expect};

/// \[DESIGN\] DER's tag of a certificate's version, `[0]` explicit
/// [RFC 5280 §4.1].
pub const VERSION: u8 = 0xa0;
/// The fields of tbsCertificate before the validity, other than the
/// version.
const BEFORE_VALIDITY: usize = 3;

/// What a certificate says of whom it names and when it holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Described {
    /// The subject, written as RFC 4514 §2 writes a name, as
    /// `CN=ann,O=Example`.
    pub subject: String,
    /// The subject's one common name, the user the server's mechanism
    /// `certificate` maps it to, if it has exactly one.
    pub common_name: Option<String>,
    /// The first second it is valid [RFC 5280 §4.1.2.5].
    pub not_before: Time,
    /// The last second it is valid [RFC 5280 §4.1.2.5].
    pub not_after: Time,
}

/// The fields of the tbsCertificate of the certificate `der`, from its
/// serial number on.
fn fields(der: &[u8]) -> Option<&[u8]> {
    let (certificate, _) = expect(der, SEQUENCE)?;
    let (fields, _) = expect(certificate, SEQUENCE)?;
    Some(expect(fields, VERSION).map_or(fields, |(_, rest)| rest))
}

/// The validity's two times of the certificate `der`, and its fields after
/// the validity.
fn validity(der: &[u8]) -> Option<((Time, Time), &[u8])> {
    let mut walked = fields(der)?;
    for _ in 0..BEFORE_VALIDITY {
        walked = element(walked)?.2;
    }
    let (validity, after) = expect(walked, SEQUENCE)?;
    let (not_before, rest) = time(validity)?;
    let (not_after, end) = time(rest)?;
    end.is_empty().then_some(((not_before, not_after), after))
}

/// The body of the subject of the certificate `der`. The validity is
/// stepped over unread, so the server's reading of a name does not hang on
/// how a time is written.
fn subject(der: &[u8]) -> Option<&[u8]> {
    let mut walked = fields(der)?;
    for _ in 0..=BEFORE_VALIDITY {
        walked = element(walked)?.2;
    }
    expect(walked, SEQUENCE).map(|(body, _)| body)
}

/// The one common name of the subject of the certificate `der`, if it has
/// exactly one, of UTF-8. It is none if it has none or more, or `der` is not
/// a certificate.
pub fn common_name(der: &[u8]) -> Option<String> {
    name::common_name(subject(der)?)
}

/// The first second the certificate `der` is valid, its notBefore [RFC
/// 5280 §4.1.2.5], none if it is not a certificate or its validity is not
/// of RFC 5280's profile. The server compares it with its user's
/// certificate cutoff (RULES.md D3021).
pub fn not_before(der: &[u8]) -> Option<Time> {
    validity(der).map(|((not_before, _), _)| not_before)
}

/// The subject and validity of the certificate `der`, none if it is not a
/// certificate or its validity is not of RFC 5280's profile.
pub fn describe(der: &[u8]) -> Option<Described> {
    let ((not_before, not_after), after) = validity(der)?;
    let (subject, _) = expect(after, SEQUENCE)?;
    Some(Described { subject: name::text(subject)?, common_name: name::common_name(subject), not_before, not_after })
}

#[cfg(test)]
mod tests {
    use super::super::OID;
    use super::super::name::{COMMON_NAME, SET};
    use super::super::time::{GENERALIZED_TIME, UTC_TIME};
    use super::*;

    /// The DER of `tag` around `body`, its length in the short or long form.
    fn tlv(tag: u8, body: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        if body.len() < 0x80 {
            out.push(u8::try_from(body.len()).unwrap());
        } else {
            out.extend([0x82, u8::try_from(body.len() >> 8_u32).unwrap(), u8::try_from(body.len() & 0xff).unwrap()]);
        }
        out.extend(body);
        out
    }

    /// A certificate's DER, of the subject attributes `subject`, the
    /// validity `validity`, with a version or not.
    fn certificate(subject: &[(&[u8], u8, &str)], validity: &[u8], versioned: bool) -> Vec<u8> {
        let name: Vec<u8> = subject
            .iter()
            .flat_map(|(oid, tag, text)| tlv(SET, &tlv(SEQUENCE, &[tlv(OID, oid), tlv(*tag, text.as_bytes())].concat())))
            .collect();
        let mut fields = if versioned { tlv(VERSION, &tlv(0x02, &[2])) } else { Vec::new() };
        let tail = [tlv(0x02, &[1]), tlv(SEQUENCE, &[]), tlv(SEQUENCE, &[]), tlv(SEQUENCE, validity), tlv(SEQUENCE, &name)];
        fields.extend([&tail.concat()[..], &tlv(SEQUENCE, &[0; 200])].concat());
        tlv(SEQUENCE, &[tlv(SEQUENCE, &fields), tlv(SEQUENCE, &[]), tlv(0x03, &[0])].concat())
    }

    /// A validity of a UTCTime and a GeneralizedTime.
    fn validity_of(not_before: &str, not_after: &str) -> Vec<u8> {
        [tlv(UTC_TIME, not_before.as_bytes()), tlv(GENERALIZED_TIME, not_after.as_bytes())].concat()
    }

    const ORG: &[u8] = &[0x55, 0x04, 0x0a];

    /// Verifies: [DESIGN] RFC 5280 §4.1.2.5, §4.1.2.6, RULES.md D2561. A
    /// certificate is described by its subject as RFC 4514 writes it, its
    /// one common name and its validity's two times, with a version or
    /// without, a UTCTime and a GeneralizedTime both read.
    #[test]
    fn a_certificate_is_described() {
        let validity = validity_of("240101000000Z", "20991231235959Z");
        let ann = certificate(&[(ORG, 0x0c, "Example"), (COMMON_NAME, 0x0c, "ann")], &validity, true);
        let described = describe(&ann).unwrap();
        assert_eq!(described.subject, "CN=ann,O=Example");
        assert_eq!(described.common_name.as_deref(), Some("ann"));
        assert_eq!(described.not_before.to_string(), "2024-01-01 00:00:00 UTC");
        assert_eq!(described.not_after.to_string(), "2099-12-31 23:59:59 UTC");
        let unversioned = describe(&certificate(&[(ORG, 0x0c, "Example")], &validity, false)).unwrap();
        assert_eq!((unversioned.subject.as_str(), unversioned.common_name), ("O=Example", None));
    }

    /// Verifies: [EXTENSION] RFC 5280 §4.1.2.5, RULES.md D3021. A
    /// certificate's notBefore is read whatever its subject holds, a
    /// UTCTime or a GeneralizedTime, and is none of DER cut short, of a
    /// validity of one time, or of a time not of the profile.
    #[test]
    fn the_not_before_is_read() {
        let utc = certificate(&[(ORG, 0x0c, "Example")], &validity_of("240101000000Z", "20991231235959Z"), true);
        assert_eq!(not_before(&utc).map(|t| t.unix_seconds()), Some(1_704_067_200));
        let general = [tlv(GENERALIZED_TIME, b"20250601120000Z"), tlv(GENERALIZED_TIME, b"20991231235959Z")].concat();
        let later = certificate(&[(COMMON_NAME, 0x0c, "ann")], &general, false);
        assert_eq!(not_before(&later).map(|t| t.to_string()).as_deref(), Some("2025-06-01 12:00:00 UTC"));
        assert_eq!(not_before(&utc[..20]), None, "cut short");
        assert_eq!(not_before(&certificate(&[], &tlv(UTC_TIME, b"240101000000Z"), true)), None, "one time");
        assert_eq!(not_before(&certificate(&[], &validity_of("2401010000Z", "20991231235959Z"), true)), None, "not of the profile");
    }

    /// Verifies: [DESIGN] RULES.md D42, D43. A certificate's one common
    /// name is read in UTF8String, PrintableString or IA5String, with a
    /// version or without, its lengths short or long, and whatever its
    /// validity holds. It is none with no common name, two, one of another
    /// string type, or one not UTF-8.
    #[test]
    fn the_one_common_name_is_read() {
        let v = validity_of("240101000000Z", "20991231235959Z");
        let one = certificate(&[(ORG, 0x0c, "Example"), (COMMON_NAME, 0x0c, "ann")], &v, true);
        assert_eq!(common_name(&one).as_deref(), Some("ann"));
        assert_eq!(common_name(&certificate(&[(COMMON_NAME, 0x13, "BOB")], &v, false)).as_deref(), Some("BOB"));
        assert_eq!(common_name(&certificate(&[(COMMON_NAME, 0x16, "c")], &[], true)).as_deref(), Some("c"), "no times");
        assert_eq!(common_name(&certificate(&[(ORG, 0x0c, "Example")], &v, true)), None, "none");
        assert_eq!(common_name(&certificate(&[(COMMON_NAME, 0x0c, "a"), (COMMON_NAME, 0x0c, "b")], &v, true)), None, "two");
        assert_eq!(common_name(&certificate(&[(COMMON_NAME, 0x1e, "a")], &v, true)), None, "a BMPString");
        let mut bad = certificate(&[(COMMON_NAME, 0x0c, "é")], &v, true);
        let at = bad.windows(2).position(|w| w == "é".as_bytes()).unwrap();
        bad[at] = 0xff;
        assert_eq!(common_name(&bad), None, "not UTF-8");
    }

    /// Verifies: [DESIGN] RULES.md D2561, R-ERR-1. DER not of a certificate
    /// gives no description and no name, and never a panic. The cases are
    /// empty DER, DER cut short at each byte, a length of more than four
    /// bytes or of none, a validity of one time or three, a time not of the
    /// profile, and a subject's attribute not a sequence.
    #[test]
    fn malformed_der_gives_none() {
        let v = validity_of("240101000000Z", "20991231235959Z");
        let whole = certificate(&[(COMMON_NAME, 0x0c, "ann")], &v, true);
        for cut in 0..whole.len() {
            assert_eq!(describe(&whole[..cut]), None, "cut at {cut}");
            assert_eq!(common_name(&whole[..cut]), None, "cut at {cut}");
        }
        assert_eq!(common_name(&[SEQUENCE, 0x85, 0, 0, 0, 0, 0]), None);
        assert_eq!(describe(&[SEQUENCE, 0x80]), None);
        let one = tlv(UTC_TIME, b"240101000000Z");
        for validity in [one.clone(), [v.clone(), one].concat(), validity_of("2401010000Z", "20991231235959Z")] {
            assert_eq!(describe(&certificate(&[(COMMON_NAME, 0x0c, "ann")], &validity, true)), None);
        }
        let at = whole.windows(4).position(|w| w == [SET, 0x0c, SEQUENCE, 0x0a]).unwrap();
        let mut not_sequence = whole.clone();
        not_sequence[at + 2] = SET;
        assert_eq!(common_name(&not_sequence), None);
        assert_eq!(describe(&not_sequence), None);
    }
}
