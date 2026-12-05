//! \[DESIGN\] The extended key usages a certificate names [RFC 5280
//! §4.2.1.12], for which a replica checks its own certificate as it takes
//! it (RULES.md D1626). They are read from its DER by walking its fields to
//! its extensions [RFC 5280 §4.1.2.9], as the subject's common name is read
//! (`turborel_protocol::der::common_name`), by the lengths and tags of DER
//! alone [ITU-T X.690 §8.1].
//!
//! A certificate with no such extension may serve any purpose. One with it
//! serves only those it lists. That is what the verifier of the peer at
//! either end of a handshake holds a certificate to.
//!
//! ```text
//! tbsCertificate  SEQUENCE { [0] version OPTIONAL, serialNumber, signature,
//!                            issuer, validity, subject, subjectPublicKeyInfo,
//!                            [1] OPTIONAL, [2] OPTIONAL, [3] extensions OPTIONAL }
//! Extension       SEQUENCE { extnID OID, critical BOOLEAN DEFAULT FALSE,
//!                            extnValue OCTET STRING }
//! ExtKeyUsageSyntax  SEQUENCE OF KeyPurposeId OID
//! ```

use turborel_protocol::der::{OID, SEQUENCE, VERSION, element, expect};

/// \[DESIGN\] DER's tag of a certificate's extensions, `[3]` explicit
/// [RFC 5280 §4.1].
const EXTENSIONS: u8 = 0xa3;
/// \[DESIGN\] DER's tag of a BOOLEAN [X.690 §8.2], an extension's
/// criticality.
pub(super) const BOOLEAN: u8 = 0x01;
/// \[DESIGN\] DER's tag of an OCTET STRING [X.690 §8.7], an extension's
/// value.
pub(super) const OCTET_STRING: u8 = 0x04;
/// \[DESIGN\] The fields of tbsCertificate up to its subject's public key,
/// other than the version, which the extensions come after.
const BEFORE_EXTENSIONS: usize = 6;
/// \[DESIGN\] The DER of id-ce-extKeyUsage, 2.5.29.37 [RFC 5280 §4.2.1.12],
/// as its body without tag and length.
const EXTENDED_KEY_USAGE: &[u8] = &[0x55, 0x1d, 0x25];
/// \[DESIGN\] The DER of id-kp-serverAuth, 1.3.6.1.5.5.7.3.1 [RFC 5280
/// §4.2.1.12], which a certificate a TLS server presents serves.
pub const SERVER_AUTH: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01];
/// \[DESIGN\] The DER of id-kp-clientAuth, 1.3.6.1.5.5.7.3.2 [RFC 5280
/// §4.2.1.12], which a certificate a TLS client presents serves.
pub const CLIENT_AUTH: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x02];

/// What a certificate's extended key usage allows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Usage<'a> {
    /// It has no such extension, so it serves any purpose.
    Unrestricted,
    /// The purposes it lists, the DER of each one's identifier.
    Only(Vec<&'a [u8]>),
}

impl Usage<'_> {
    /// Whether it serves `purpose`, the DER of the purpose's identifier.
    pub fn allows(&self, purpose: &[u8]) -> bool {
        match self {
            Usage::Unrestricted => true,
            Usage::Only(listed) => listed.contains(&purpose),
        }
    }
}

/// The body of the extensions of the certificate `der`, a sequence of
/// extensions, empty if it has none.
pub(super) fn extensions(der: &[u8]) -> Option<&[u8]> {
    let (certificate, _) = expect(der, SEQUENCE)?;
    let (mut fields, _) = expect(certificate, SEQUENCE)?;
    if let Some((_, rest)) = expect(fields, VERSION) {
        fields = rest;
    }
    for _ in 0..BEFORE_EXTENSIONS {
        fields = element(fields)?.2;
    }
    while !fields.is_empty() {
        let (tag, body, rest) = element(fields)?;
        if tag == EXTENSIONS {
            return expect(body, SEQUENCE).map(|(list, _)| list);
        }
        fields = rest;
    }
    Some(&[])
}

/// The purposes listed in `value`, an extended key usage's value.
fn purposes(value: &[u8]) -> Option<Vec<&[u8]>> {
    let (mut listed, _) = expect(value, SEQUENCE)?;
    let mut found = Vec::new();
    while !listed.is_empty() {
        let (purpose, rest) = expect(listed, OID)?;
        found.push(purpose);
        listed = rest;
    }
    Some(found)
}

/// What the extended key usage of the certificate `der` allows. It is none
/// if `der` is not a certificate whose extensions can be read.
pub fn extended_key_usage(der: &[u8]) -> Option<Usage<'_>> {
    let mut list = extensions(der)?;
    while !list.is_empty() {
        let (extension, rest) = expect(list, SEQUENCE)?;
        list = rest;
        let (id, mut after) = expect(extension, OID)?;
        if id != EXTENDED_KEY_USAGE {
            continue;
        }
        if let Some((_, value)) = expect(after, BOOLEAN) {
            after = value;
        }
        let (value, _) = expect(after, OCTET_STRING)?;
        return purposes(value).map(Usage::Only);
    }
    Some(Usage::Unrestricted)
}

#[cfg(test)]
mod tests {
    use rustls::pki_types::CertificateDer;
    use rustls::pki_types::pem::PemObject;
    use turborel_test_support::tls::{Usages, issued, pki};

    use super::*;

    /// The DER of the first certificate of the PEM file `path`.
    fn der(path: &std::path::Path) -> Vec<u8> {
        CertificateDer::from_pem_file(path).unwrap().to_vec()
    }

    /// Verifies: [DESIGN] RULES.md D1626. A certificate listing serverAuth
    /// alone allows serverAuth and not clientAuth, one listing clientAuth
    /// the other way round, and one listing both allows both. One with no
    /// extended key usage, as the test authority's server certificate,
    /// allows any purpose. The extension is found among others, as rcgen
    /// writes the subject's names and key identifiers beside it.
    #[test]
    fn the_purposes_a_certificate_lists_are_read() {
        let authority = pki("usage");
        let allowed = |usages: Usages| {
            let identity = issued(&authority, &format!("{usages:?}"), usages);
            let read = der(&identity.chain);
            let usage = extended_key_usage(&read).unwrap();
            (usage.allows(SERVER_AUTH), usage.allows(CLIENT_AUTH))
        };
        assert_eq!(allowed(Usages::Server), (true, false));
        assert_eq!(allowed(Usages::Client), (false, true));
        assert_eq!(allowed(Usages::Both), (true, true));
        let unrestricted = der(&authority.chain);
        assert_eq!(extended_key_usage(&unrestricted), Some(Usage::Unrestricted));
        assert!(!Usage::Only(Vec::new()).allows(SERVER_AUTH), "an empty list allows nothing");
    }

    /// Verifies: [DESIGN] RULES.md D1626, R-ERR-1. DER not of a certificate
    /// gives no usage, and never a panic. The cases are a certificate cut
    /// short at each byte, empty DER, and a length of more than four bytes.
    #[test]
    fn malformed_der_gives_no_usage() {
        let authority = pki("usage-malformed");
        let whole = der(&issued(&authority, "cut", Usages::Server).chain);
        for cut in 0..whole.len() {
            assert_eq!(extended_key_usage(&whole[..cut]), None, "cut at {cut}");
        }
        assert_eq!(extended_key_usage(&[]), None);
        assert_eq!(extended_key_usage(&[SEQUENCE, 0x85, 0, 0, 0, 0, 0]), None);
    }
}
