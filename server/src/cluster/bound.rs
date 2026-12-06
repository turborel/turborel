//! \[EXTENSION\] Node certificates bound to ranges (RULES.md D3590). The
//! links between a cluster's nodes are secured by mutual TLS, so every node
//! presents a certificate its authority issued. A certificate whose subject
//! alternative names hold a uniform resource identifier `turborel:range:N`
//! binds its holder to range N, and one holding several binds it to each.
//! One that names no range binds its holder to none in particular, so it
//! serves every range, as a log node's does and as every certificate issued
//! before did.
//!
//! A log or page node takes a link's requests only of a range the
//! certificates at both ends bind (`Bindings`): the asker's, so a compute
//! node issued for range 1 cannot claim or read range 2, and its own, so a
//! node bound to some ranges holds no group of another. A member's link of
//! a group is so taken too. A refusal is the service's UNBOUND, which the
//! asker reports with SQLSTATE 28T02 and SQLCODE -104, a refusal of the
//! statement that leaves its session and connection (RULES.md D3720). A
//! page or compute node whose own certificate does not bind each range of
//! its CLUSTER.RANGES refuses to start, saying so, rather than be refused
//! at each request. With REPLICATION.TLS OFF no certificate is presented,
//! and nothing is bound.
//! A certificate names its role too, and unless CLUSTER.CERTIFICATES is
//! OPEN a compute node's naming no range, and plain links, are refused
//! (`cluster/roles.rs`, RULES.md D3760, D3761).

use std::collections::BTreeSet;

use turborel::db::Database;
use turborel::error::{Code, Result, SqlError, SqlState};

use crate::replication::own_certificate;

/// \[EXTENSION\] What begins the uniform resource identifier by which a
/// node's certificate names a range it is bound to, as `turborel:range:7`.
/// Its scheme is matched as RFC 3986 §3.1 says, whatever its case.
pub const RANGE_URI: &str = "turborel:range:";

/// \[EXTENSION\] The ranges a certificate binds its holder to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Binding {
    /// It names no range, so its holder serves every one.
    Every,
    /// The ranges it names. A name that is no range number binds to none,
    /// so a certificate whose names cannot be read binds to nothing.
    Ranges(BTreeSet<u64>),
}

/// What follows `RANGE_URI` in `uri`, if it begins so.
fn named(uri: &str) -> Option<&str> {
    let scheme = uri.get(..RANGE_URI.len()).filter(|s| s.eq_ignore_ascii_case(RANGE_URI))?;
    uri.get(scheme.len()..)
}

/// The range `number` names, if it is a range number from 1.
fn range(number: &str) -> Option<u64> {
    number.parse::<u64>().ok().filter(|r| *r > 0)
}

impl Binding {
    /// \[EXTENSION\] What the certificate `der` binds its holder to.
    pub fn of(der: &[u8]) -> Binding {
        let Some(uris) = crate::tls::uri_names(der) else { return Binding::Ranges(BTreeSet::new()) };
        let names: Vec<&str> = uris.iter().filter_map(|u| named(u)).collect();
        if names.is_empty() {
            return Binding::Every;
        }
        Binding::Ranges(names.into_iter().filter_map(range).collect())
    }

    /// \[EXTENSION\] Whether its holder may act for `range`.
    pub fn allows(&self, range: u64) -> bool {
        match self {
            Binding::Every => true,
            Binding::Ranges(ranges) => ranges.contains(&range),
        }
    }
}

/// \[EXTENSION\] The bindings of a link's two ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bindings {
    /// The node's own certificate's.
    pub own: Binding,
    /// The certificate of the node at the link's other end.
    pub peer: Binding,
}

impl Bindings {
    /// \[EXTENSION\] Those of a link no certificate secures, which bind
    /// nothing.
    pub const OPEN: Bindings = Bindings { own: Binding::Every, peer: Binding::Every };

    /// \[EXTENSION\] Why a request of `range` over the link is refused, if
    /// it is: a certificate at either end that does not bind it.
    pub fn refused(&self, range: u64) -> Option<String> {
        if !self.peer.allows(range) {
            return Some(format!("the certificate of the node asking binds it to other ranges than range {range}"));
        }
        self.own_refused(range)
    }

    /// \[EXTENSION\] Why a request of `range` over the link is refused by
    /// the node's own certificate alone, if it is, as a request of any
    /// range is (RULES.md D3880).
    pub fn own_refused(&self, range: u64) -> Option<String> {
        (!self.own.allows(range)).then(|| format!("this node's certificate binds it to other ranges than range {range}"))
    }
}

/// \[EXTENSION\] The error of a request refused for a range a certificate
/// does not bind, `why` (SQLCODE -104, SQLSTATE 28T02). It is the
/// statement's, so it never reads as a connection's failure, which class 28
/// with SQLCODE -919 is (RULES.md D3720).
pub fn unbound(why: &str) -> SqlError {
    SqlError::new(Code::Privilege, format!("[EXTENSION] RULES.md D3590: {why}")).with_state(SqlState::RANGE_NOT_BOUND)
}

/// \[EXTENSION\] Refuses a node of `db`'s settings whose own certificate
/// does not bind each of `ranges`, the ranges it keeps or writes.
///
/// # Errors
///
/// SQLCODE -104, SQLSTATE 28T02, naming the first range not bound; as the
/// member TLS's files are taken.
pub fn own_binds(db: &Database, ranges: &[u64]) -> Result<()> {
    let Some(own) = own_certificate(db)? else { return Ok(()) };
    let binding = Binding::of(&own);
    match ranges.iter().find(|r| !binding.allows(**r)) {
        Some(range) => Err(unbound(&format!(
            "the node's certificate binds it to other ranges than range {range}, which its CLUSTER.RANGES names, so it would be refused"
        ))),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use rustls::pki_types::CertificateDer;
    use rustls::pki_types::pem::PemObject;
    use turborel_test_support::tls::{node_certificate, pki};

    use super::*;

    /// What a certificate `pki` issued, naming `uris`, binds.
    fn binding_of(authority: &turborel_test_support::tls::Pki, name: &str, uris: &[&str]) -> Binding {
        let uris: Vec<String> = uris.iter().map(|u| (*u).to_owned()).collect();
        let identity = node_certificate(authority, name, &uris);
        Binding::of(&CertificateDer::from_pem_file(&identity.chain).unwrap())
    }

    /// Verifies: [EXTENSION] RULES.md D3590. A certificate naming no range
    /// binds its holder to none, so it serves every range. One naming
    /// ranges binds it to those alone, its scheme of any case, other URIs
    /// passed over. A name of the scheme that is no range number from 1
    /// binds to nothing more, and DER that is no certificate binds to
    /// nothing at all.
    #[test]
    fn a_certificate_binds_the_ranges_it_names() {
        let authority = pki("bound-of");
        assert_eq!(binding_of(&authority, "none", &[]), Binding::Every);
        assert_eq!(binding_of(&authority, "other", &["https://example.org/r"]), Binding::Every, "another URI");
        let two = binding_of(&authority, "two", &["turborel:range:1", "TURBOREL:RANGE:3", "https://example.org/r"]);
        assert_eq!(two, Binding::Ranges(BTreeSet::from([1, 3])));
        assert!(two.allows(3) && !two.allows(2));
        let wrong = binding_of(&authority, "wrong", &["turborel:range:0", "turborel:range:x", "turborel:range:"]);
        assert_eq!(wrong, Binding::Ranges(BTreeSet::new()));
        assert!(!wrong.allows(1));
        assert_eq!(Binding::of(&[0x30, 0x03, 0x02, 0x01]), Binding::Ranges(BTreeSet::new()), "no certificate");
    }

    /// Verifies: [EXTENSION] RULES.md D3590. A request over a link is
    /// refused unless both ends' certificates bind its range, by the MC/DC
    /// pairs of the two conditions: the asker's not binding it refuses
    /// whatever the node's own (pair one), and with the asker's binding it,
    /// the node's own not binding it refuses (pair two). A link no
    /// certificate secures refuses nothing.
    #[test]
    fn a_link_refuses_a_range_either_end_does_not_bind() {
        let one = Binding::Ranges(BTreeSet::from([1]));
        let both = |own: &Binding, peer: &Binding| Bindings { own: own.clone(), peer: peer.clone() };
        assert_eq!(both(&Binding::Every, &Binding::Every).refused(2), None);
        let asker = both(&Binding::Every, &one).refused(2).unwrap();
        assert!(asker.contains("the node asking"), "{asker}");
        let own = both(&one, &Binding::Every).refused(2).unwrap();
        assert!(own.contains("this node's"), "{own}");
        assert_eq!(both(&one, &one).refused(1), None);
        assert_eq!(Bindings::OPEN.refused(9), None);
    }

    /// Verifies: [EXTENSION] RULES.md D3720, D3590. A range a certificate
    /// does not bind is refused with SQLSTATE 28T02 and SQLCODE -104, so a
    /// client neither takes the connection as lost nor reports it FATAL,
    /// while a refusal of credentials (28000, SQLCODE -919) ends the
    /// connection still. Regression test (R-TEST-7). It carried SQLCODE
    /// -919, so a client dropped a connection the server went on serving.
    #[test]
    fn a_range_not_bound_is_the_statements_refusal() {
        let refused = unbound("why");
        assert_eq!((refused.code, refused.sqlstate()), (Code::Privilege, SqlState::RANGE_NOT_BOUND));
        let told = turborel_protocol::Failure::from(&refused);
        assert_eq!((told.sqlcode, told.sqlstate.as_str()), (-104_i32, "28T02"));
        assert!(!told.ends_connection(), "{told}");
        let severity = told.diagnostics.as_ref().and_then(|d| d.severity.clone());
        assert_eq!(severity.as_deref(), Some(turborel_protocol::ERROR));
        let credentials = SqlError::new(Code::Connection, "no").with_state(SqlState::INVALID_AUTHORIZATION);
        assert!(turborel_protocol::Failure::from(&credentials).ends_connection(), "28000 of SQLCODE -919");
    }
}
