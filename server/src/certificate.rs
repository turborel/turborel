//! \[DESIGN\] The mechanism `certificate` (RULES.md D42, D43). A client
//! proves who it is by the certificate it presented over TLS, which TLS
//! verified against the authorities of SERVER.TLS_CLIENT_CA. The
//! certificate is the user's if the common name of its subject, read as an
//! `<identifier>` as a user's name is [ISO/IEC 9075:1992 §5.4], is the
//! user named, and the user is one of the database's. So `CN=ann` logs in
//! as ANN. One name, compared whole, is the simplest mapping that cannot
//! be stretched. Whoever the authorities certify as ANN may log in as ANN,
//! and no one else may by that certificate.
//!
//! \[EXTENSION\] Only a user that signs in by certificate is signed into
//! so. A user that signs in by password alone is refused as a certificate
//! naming another user is, with the same words, so a client cannot tell
//! how a user signs in (RULES.md D2732).
//!
//! \[EXTENSION\] A certificate of the user issued before the cutoff the
//! user keeps, by its notBefore, is refused with SQLSTATE 28T01 (RULES.md
//! D3021, D3023). It is checked only once the certificate is found the
//! user's, so it tells nothing but to a client holding a verified
//! certificate of that user.

use turborel::db::Database;

use crate::auth::{Authenticator, Exchange, Peer, Step};

/// The name of the mechanism of `Certificate`.
pub const MECHANISM: &str = "certificate";

/// \[DESIGN\] The mechanism `certificate`.
pub struct Certificate {
    db: Database,
}

impl Certificate {
    /// The mechanism over the users of `db`.
    pub fn new(db: Database) -> Certificate {
        Certificate { db }
    }
}

impl Authenticator for Certificate {
    fn mechanism(&self) -> &'static str {
        MECHANISM
    }

    fn begin(&self, user: &str, peer: &Peer) -> Box<dyn Exchange> {
        Box::new(Presented { db: self.db.clone(), user: user.to_owned(), name: peer.certificate.clone(), issued: peer.issued })
    }
}

/// An exchange of `Certificate`. It holds the user named, and its
/// certificate's common name, if one was presented and verified, and when
/// that was issued, if its validity was read.
struct Presented {
    db: Database,
    user: String,
    name: Option<String>,
    issued: Option<i64>,
}

impl Exchange for Presented {
    fn step(&mut self, _: &[u8]) -> Step {
        let Some(name) = &self.name else {
            return Step::Refuse("[DESIGN] no certificate of SERVER.TLS_CLIENT_CA's authorities, of one common name, was presented".into());
        };
        let named = turborel::lexer::authorization_identifier(name).is_ok_and(|id| id == self.user);
        if named && self.db.signs_in_by_certificate(&self.user).unwrap_or(false) {
            if !self.db.certificate_issued_in_time(&self.user, self.issued).unwrap_or(false) {
                return Step::Superseded(format!("[EXTENSION] the certificate was issued before {}'s cutoff", self.user));
            }
            return Step::Accept(self.user.clone());
        }
        Step::Refuse("[DESIGN] the certificate is not of the user named".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use turborel::db::{SignIn, UserLimits};

    /// Verifies: [DESIGN] RULES.md D43, D2732. A certificate's common name
    /// read as an identifier names the user, who must be one that signs in
    /// by certificate, so `ann` is ANN. Another name, a name that is no
    /// identifier, a user not there, or no certificate are refused. A user
    /// that signs in by password alone is refused with the words of a
    /// certificate of another user, and one that signs in by either is
    /// accepted.
    #[test]
    fn a_certificate_names_its_user() {
        let db = Database::new();
        db.create_user("ANN", b"").unwrap();
        db.create_user("CAROL", b"v").unwrap();
        db.create_user_signing_in("DAN", (b"v", SignIn::PasswordOrCertificate), UserLimits::default()).unwrap();
        let mechanism = Certificate::new(db);
        let with = |name: Option<&str>| Peer { certificate: name.map(str::to_owned), ..Peer::local() };
        assert_eq!(mechanism.begin("ANN", &with(Some("ann"))).step(b""), Step::Accept("ANN".into()));
        assert_eq!(mechanism.begin("DAN", &with(Some("dan"))).step(b""), Step::Accept("DAN".into()));
        for (user, name) in [("ANN", Some("bob")), ("ANN", Some("a b")), ("BOB", Some("bob")), ("ANN", None)] {
            assert!(matches!(mechanism.begin(user, &with(name)).step(b""), Step::Refuse(_)), "{user} {name:?}");
        }
        let other = mechanism.begin("ANN", &with(Some("bob"))).step(b"");
        assert_eq!(mechanism.begin("CAROL", &with(Some("carol"))).step(b""), other, "a password user, as another's certificate");
        assert_eq!(mechanism.mechanism(), MECHANISM);
    }

    /// Verifies: [EXTENSION] RULES.md D3021, D3023. Once ANN keeps a
    /// cutoff, her certificate issued before it is refused as superseded,
    /// naming her, and one issued at it or after, or before it was set, is
    /// taken as before. One whose notBefore could not be read is refused
    /// while she keeps a cutoff. A certificate of another user, and one of
    /// CAROL, who signs in by password alone and keeps a cutoff too, are
    /// refused as before, not as superseded. Taking the cutoff away takes
    /// her old certificate again.
    #[test]
    fn a_certificate_issued_before_its_users_cutoff_is_refused() {
        let db = Database::new();
        db.create_user("ANN", b"").unwrap();
        db.create_user("CAROL", b"v").unwrap();
        let mechanism = Certificate::new(db.clone());
        let at = |name: &str, issued: Option<i64>| Peer { certificate: Some(name.to_owned()), issued, ..Peer::local() };
        let (before, cutoff_second, after) = (1_799_999_999, 1_800_000_000, 1_800_000_001);
        assert_eq!(mechanism.begin("ANN", &at("ann", Some(before))).step(b""), Step::Accept("ANN".into()), "no cutoff yet");
        for user in ["ANN", "CAROL"] {
            db.refuse_certificates_before(user, Some(1_800_000_000_000_000)).unwrap();
        }
        let superseded = Step::Superseded("[EXTENSION] the certificate was issued before ANN's cutoff".into());
        assert_eq!(mechanism.begin("ANN", &at("ann", Some(before))).step(b""), superseded);
        assert_eq!(mechanism.begin("ANN", &at("ann", None)).step(b""), superseded, "unread");
        for issued in [cutoff_second, after] {
            assert_eq!(mechanism.begin("ANN", &at("ann", Some(issued))).step(b""), Step::Accept("ANN".into()), "{issued}");
        }
        let another = mechanism.begin("ANN", &at("bob", Some(before))).step(b"");
        assert!(matches!(another, Step::Refuse(_)), "{another:?}");
        assert_eq!(mechanism.begin("CAROL", &at("carol", Some(before))).step(b""), another, "a password user");
        db.refuse_certificates_before("ANN", None).unwrap();
        assert_eq!(mechanism.begin("ANN", &at("ann", Some(before))).step(b""), Step::Accept("ANN".into()), "taken away");
    }
}
