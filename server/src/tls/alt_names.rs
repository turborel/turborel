//! \[DESIGN\] The uniform resource identifiers a certificate's subject
//! alternative names hold [RFC 5280 §4.2.1.6], from which a node of the
//! cluster reads the ranges a certificate binds its holder to (RULES.md
//! D3590). They are read from its DER by walking its fields to its
//! extensions (`usage.rs`), by the lengths and tags of DER alone [ITU-T
//! X.690 §8.1], as its extended key usage is.
//!
//! ```text
//! SubjectAltName  ::= GeneralNames
//! GeneralNames    ::= SEQUENCE SIZE (1..MAX) OF GeneralName
//! GeneralName     ::= CHOICE { ..., uniformResourceIdentifier [6] IA5String, ... }
//! ```

use turborel_protocol::der::{OID, SEQUENCE, element, expect};

use super::usage::{BOOLEAN, OCTET_STRING, extensions};

/// \[DESIGN\] The DER of id-ce-subjectAltName, 2.5.29.17 [RFC 5280
/// §4.2.1.6], as its body without tag and length.
const SUBJECT_ALT_NAME: &[u8] = &[0x55, 0x1d, 0x11];
/// \[DESIGN\] DER's tag of a GeneralName that is a uniformResourceIdentifier,
/// `[6]` implicit and primitive [RFC 5280 §4.2.1.6].
const URI: u8 = 0x86;

/// The uniform resource identifiers among `value`, a subject alternative
/// name's value, in their order. Names of other kinds are passed over.
fn uris(value: &[u8]) -> Option<Vec<String>> {
    let (mut names, _) = expect(value, SEQUENCE)?;
    let mut found = Vec::new();
    while !names.is_empty() {
        let (tag, body, rest) = element(names)?;
        if tag == URI {
            // An IA5String is ASCII, so one not UTF-8 is malformed.
            found.push(String::from_utf8(body.to_vec()).ok()?);
        }
        names = rest;
    }
    Some(found)
}

/// The uniform resource identifiers the subject alternative names of the
/// certificate `der` hold, none listed if it has no such extension. It is
/// none if `der` is not a certificate whose extensions can be read.
pub fn uri_names(der: &[u8]) -> Option<Vec<String>> {
    let mut list = extensions(der)?;
    while !list.is_empty() {
        let (extension, rest) = expect(list, SEQUENCE)?;
        list = rest;
        let (id, mut after) = expect(extension, OID)?;
        if id != SUBJECT_ALT_NAME {
            continue;
        }
        if let Some((_, value)) = expect(after, BOOLEAN) {
            after = value;
        }
        let (value, _) = expect(after, OCTET_STRING)?;
        return uris(value);
    }
    Some(Vec::new())
}

#[cfg(test)]
mod tests {
    use rustls::pki_types::CertificateDer;
    use rustls::pki_types::pem::PemObject;
    use turborel_test_support::tls::{Usages, issued, node_certificate, pki};

    use super::*;

    /// The DER of the first certificate of the PEM file `path`.
    fn der(path: &std::path::Path) -> Vec<u8> {
        CertificateDer::from_pem_file(path).unwrap().to_vec()
    }

    /// Verifies: [DESIGN] RFC 5280 §4.2.1.6, RULES.md D3590. A
    /// certificate's uniform resource identifiers are read in their order,
    /// passing over its DNS name beside them. One with a DNS name alone
    /// lists none, as does the authority's, which has no such extension.
    #[test]
    fn the_uris_a_certificate_names_are_read() {
        let authority = pki("alt-names");
        let uris = vec!["turborel:range:2".to_owned(), "https://example.org/n".to_owned()];
        let named = der(&node_certificate(&authority, "named", &uris).chain);
        assert_eq!(uri_names(&named), Some(uris));
        let plain = der(&issued(&authority, "plain", Usages::Both).chain);
        assert_eq!(uri_names(&plain), Some(Vec::new()), "a DNS name alone");
        assert_eq!(uri_names(&der(&authority.authority)), Some(Vec::new()), "no such extension");
    }

    /// Verifies: [DESIGN] RULES.md D3590, R-ERR-1. DER not of a certificate
    /// gives no names, and never a panic. The cases are a certificate cut
    /// short at each byte, empty DER, and a length of more than four bytes.
    #[test]
    fn malformed_der_gives_no_names() {
        let authority = pki("alt-names-malformed");
        let whole = der(&node_certificate(&authority, "cut", &["turborel:range:1".to_owned()]).chain);
        for cut in 0..whole.len() {
            assert_eq!(uri_names(&whole[..cut]), None, "cut at {cut}");
        }
        assert_eq!(uri_names(&[]), None);
        assert_eq!(uri_names(&[SEQUENCE, 0x85, 0, 0, 0, 0, 0]), None);
    }
}
