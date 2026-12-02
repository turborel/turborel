//! \[DESIGN\] The mechanisms `scram-sha-256` and `scram-sha-256-plus`
//! (RULES.md D43, RFC 5802, RFC 7677, with the messages in
//! `turborel_protocol::scram`). A client proves it knows the user's
//! password, and the server proves it knows the user's verifier. The
//! password is never sent. The proof is checked against the StoredKey of
//! the verifier `password.rs` makes, so one verifier serves these
//! mechanisms and `password`.
//!
//! ```text
//! client: Hello, mechanism scram-sha-256(-plus), client-first
//! server: Challenge, server-first
//! client: Answer, client-final
//! server: Challenge, server-final      (the proof right)
//! client: Answer, empty                (the server's signature right)
//! server: Ready
//! ```
//!
//! The exchange does not give the password away, but one overheard lets
//! its eavesdropper try passwords against it at its own pace. So it is
//! taken over TLS, a Unix socket or a named pipe, and over plain TCP only
//! while SERVER.SCRAM_WITHOUT_TLS is ON. Over TLS, `scram-sha-256-plus`
//! binds it to the connection by the type the client names. `tls-exporter`
//! (RFC 9266), over TLS 1.3, binds the keying material the connection
//! exports (`Peer::exporter`). `tls-server-end-point` (RFC 5929 §4) binds
//! the hash of the certificate this server presented (`Peer::end_point`).
//! Either way a server in the middle, holding two connections, cannot relay
//! it. A client of `scram-sha-256` that could bind but believes the server
//! cannot is refused where it can [RFC 5802 §6]. A user not there is
//! answered with a salt made of the user's name, the same each time, as a
//! user's is. It is refused as a wrong proof is, so a client cannot tell
//! who exists. A user that signs in by certificate alone is answered as a
//! user not there, so a client cannot tell how a user signs in either
//! (RULES.md D2733).

use std::num::NonZeroU32;
use std::sync::Arc;

use aws_lc_rs::hmac;
use turborel::db::Database;
use turborel::error::{Code, Result, SqlError};
use turborel_protocol::scram::{self, First, KEY_BYTES, Keys, Offer, Server};

use crate::auth::{Authenticator, Exchange, Peer, Step};
use crate::password::{Pbkdf2, SALT_BYTES, Verifier};
use crate::settings::{self, SCRAM_WITHOUT_TLS};

/// The name of the mechanism of `Scram`.
pub const MECHANISM: &str = scram::MECHANISM;
/// The name of the mechanism of `Scram::plus`, bound to its channel.
pub const MECHANISM_PLUS: &str = scram::MECHANISM_PLUS;

/// \[DESIGN\] The mechanism `scram-sha-256`, or, of `plus`,
/// `scram-sha-256-plus`.
pub struct Scram {
    shared: Arc<Shared>,
    /// Whether it is `scram-sha-256-plus`.
    plus: bool,
}

/// What both mechanisms of a server share, so a user not there is given
/// the same salt by each, as a user is.
struct Shared {
    db: Database,
    /// A secret of this server's, of which a user not there is given a
    /// salt and keys.
    secret: hmac::Key,
    /// The iterations a user not there is given.
    iterations: NonZeroU32,
}

impl Scram {
    /// The mechanism `scram-sha-256` over the users of `db`. A user not
    /// there is given the iterations `credentials` makes verifiers of.
    ///
    /// # Errors
    ///
    /// SQLCODE -915 if the system gives no randomness.
    pub fn new(db: Database, credentials: &Pbkdf2) -> Result<Scram> {
        let mut secret = [0_u8; KEY_BYTES];
        aws_lc_rs::rand::fill(&mut secret).map_err(|_| SqlError::new(Code::Io, "[DESIGN] the system gave no randomness for a secret"))?;
        let shared = Shared { db, secret: hmac::Key::new(hmac::HMAC_SHA256, &secret), iterations: credentials.iterations() };
        Ok(Scram { shared: Arc::new(shared), plus: false })
    }

    /// The mechanism `scram-sha-256-plus`, bound to its TLS connection, of
    /// the same users and secret. A server offering binding serves both
    /// [RFC 5802 §6], and clients over TLS ask for this one.
    #[must_use]
    pub fn plus(&self) -> Scram {
        Scram { shared: Arc::clone(&self.shared), plus: true }
    }

    /// The verifier of `user`, and whether the user is there to sign in by
    /// password. For a user not there, or one that signs in by certificate
    /// alone, it is one made of its name and this server's secret (RULES.md
    /// D2733).
    fn verifier(&self, user: &str) -> (Verifier, bool) {
        if let Some(read) = self.shared.db.password_verifier(user).ok().flatten().as_deref().and_then(Verifier::read) {
            return (read, true);
        }
        let made = hmac::sign(&self.shared.secret, user.as_bytes());
        let salt = made.as_ref().get(..SALT_BYTES).unwrap_or_default().to_vec();
        let salted = made.as_ref().try_into().unwrap_or([0; KEY_BYTES]);
        (Verifier { iterations: self.shared.iterations, salt, keys: Keys::of(&salted) }, false)
    }
}

impl Authenticator for Scram {
    fn mechanism(&self) -> &'static str {
        if self.plus { MECHANISM_PLUS } else { MECHANISM }
    }

    fn begin(&self, user: &str, peer: &Peer) -> Box<dyn Exchange> {
        let allowed = peer.secure || settings::text(&self.shared.db, SCRAM_WITHOUT_TLS) == turborel::settings::ON;
        let (verifier, known) = self.verifier(user);
        let offer = Offered { plus: self.plus, end_point: peer.end_point.clone(), exporter: peer.exporter.clone() };
        Box::new(Proving { user: user.to_owned(), offer, stage: Stage::Begun { allowed, verifier, known } })
    }
}

/// How far an exchange has come.
enum Stage {
    /// Nothing taken yet. It holds whether the connection may carry the
    /// exchange, and the user's verifier, or a decoy's.
    Begun { allowed: bool, verifier: Verifier, known: bool },
    /// server-first sent.
    Challenged { server: Server, known: bool },
    /// server-final sent, and the client checks the server's signature.
    Proved,
    /// Accepted or refused.
    Over,
}

/// What an exchange's mechanism and connection offer (`Offer`).
struct Offered {
    /// Whether its mechanism is `scram-sha-256-plus`.
    plus: bool,
    /// Its connection's `tls-server-end-point`, if it has one.
    end_point: Option<Vec<u8>>,
    /// Its connection's `tls-exporter`, if it has one.
    exporter: Option<Vec<u8>>,
}

/// An exchange of `Scram`.
struct Proving {
    user: String,
    offer: Offered,
    stage: Stage,
}

/// The refusal of a wrong proof, or of a user not there, which are alike.
fn wrong() -> Step {
    Step::Refuse("[DESIGN] the user or the password is wrong".into())
}

impl Exchange for Proving {
    fn step(&mut self, input: &[u8]) -> Step {
        match std::mem::replace(&mut self.stage, Stage::Over) {
            Stage::Begun { allowed: false, .. } => Step::Refuse(
                "[DESIGN] SCRAM-SHA-256 is taken over TLS, a Unix socket or a named pipe, over plain TCP only if SERVER.SCRAM_WITHOUT_TLS is ON".into(),
            ),
            Stage::Begun { allowed: true, verifier, known } => {
                let offer = Offer { plus: self.offer.plus, end_point: self.offer.end_point.as_deref(), exporter: self.offer.exporter.as_deref() };
                let begun = First::read(input, offer).and_then(|first| Ok((first, scram::nonce()?)));
                let (first, nonce) = match begun {
                    Ok(begun) => begun,
                    Err(e) => return Step::Refuse(e.msg),
                };
                let server = Server::begin(first, &nonce, (&verifier.salt, verifier.iterations), verifier.keys);
                let challenge = server.first();
                self.stage = Stage::Challenged { server, known };
                Step::Challenge(challenge)
            }
            Stage::Challenged { server, known } => match (server.finish(input), known) {
                (Ok(last), true) => {
                    self.stage = Stage::Proved;
                    Step::Challenge(last)
                }
                (Ok(_), false) | (Err(_), _) => wrong(),
            },
            Stage::Proved => Step::Accept(self.user.clone()),
            Stage::Over => Step::Refuse("[DESIGN] SCRAM-SHA-256's exchange is over".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies: [DESIGN] RULES.md D43. An exchange answered after it is
    /// over is refused, never a panic. A user not there is given the same
    /// salt each time, another user another, and the same by
    /// `scram-sha-256-plus`, of the same secret.
    #[test]
    fn an_exchange_over_is_refused() {
        let db = Database::new();
        let scram = Scram::new(db, &Pbkdf2::new(NonZeroU32::new(10_000).unwrap())).unwrap();
        let mut exchange = scram.begin("NOBODY", &Peer::local());
        assert!(matches!(exchange.step(b"not scram"), Step::Refuse(_)));
        let Step::Refuse(over) = exchange.step(b"") else { panic!("not refused") };
        assert!(over.contains("over"), "{over}");
        let (first, second, other) = (scram.verifier("NOBODY").0.salt, scram.verifier("NOBODY").0.salt, scram.verifier("ELSE").0.salt);
        assert!(first == second && first != other && first.len() == SALT_BYTES);
        assert!(!scram.verifier("NOBODY").1);
        assert_eq!(scram.plus().verifier("NOBODY").0.salt, first, "the same under scram-sha-256-plus");
        assert_eq!((scram.mechanism(), scram.plus().mechanism()), (MECHANISM, MECHANISM_PLUS));
    }
}
