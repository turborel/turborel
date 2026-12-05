//! \[EXTENSION\] The TLS of a replica's links to the other members
//! (RULES.md D57, D1625 to D1627).
//!
//! A member presents a certificate of its own to the others, the same as it
//! connects to one and as one connects to it. It is REPLICATION.TLS_CERTIFICATE
//! and REPLICATION.TLS_KEY, or SERVER.TLS_CERTIFICATE and SERVER.TLS_KEY
//! where neither is set, so a group set up before goes on as it was. One of
//! the pair set without the other is refused. The members are verified by
//! the authorities of REPLICATION.CA, each by the name REPLICATION.MEMBERS
//! gives it. The members' listener is its own, apart from the clients',
//! so each presents its certificate with no need to tell the two kinds of
//! connection apart (D1625).
//!
//! A member's certificate is checked as it is taken. As it serves both
//! ends of mutual TLS, it must allow both serverAuth and clientAuth if it
//! lists extended key usages at all [RFC 5280 §4.2.1.12]. One that does not
//! is refused, saying which it lacks (D1626). Taken, it would fail every
//! link in one direction at the handshake.
//!
//! Each link is TLS 1.3 alone, at both ends, whatever
//! SERVER.TLS_LEAST_VERSION says, and agrees keys by the groups of
//! SERVER.TLS_KEY_EXCHANGE (`tls/offer.rs`, RULES.md D2755, D2757).
//!
//! The files are taken again without a restart, as the server's are
//! (`tls.rs`), with what the links offer. That is done as a link is made or taken after the settings
//! naming them change, and when the program asks, as `turboreld` does on
//! SIGHUP. The links up go on as they are. A reload that fails keeps what
//! there was, and is told (D1627).

use std::sync::{Arc, Mutex, PoisonError, RwLock};

use rustls::pki_types::CertificateDer;
use tokio_rustls::{TlsAcceptor, TlsConnector};
use turborel::db::Database;
use turborel::diagnostics::Event;
use turborel::error::{Code, Result, SqlError};

use crate::settings::{
    self, REPLICATION_CA, REPLICATION_TLS, REPLICATION_TLS_CERTIFICATE, REPLICATION_TLS_KEY, TLS_CERTIFICATE, TLS_KEY, TLS_KEY_EXCHANGE,
};
use crate::tls::{CLIENT_AUTH, Offer, SERVER_AUTH, extended_key_usage};

/// \[EXTENSION\] The settings naming the files a member presents and
/// verifies the others by, and the groups its links agree keys by, which a
/// replica reads before its database is opened (`read_before_open`).
pub(super) const PRESENTED: [&str; 6] =
    [REPLICATION_TLS_CERTIFICATE, REPLICATION_TLS_KEY, REPLICATION_CA, TLS_CERTIFICATE, TLS_KEY, TLS_KEY_EXCHANGE];

/// \[EXTENSION\] The extended key usages a member's certificate must allow,
/// each with its name, because a member is a TLS server to the members that
/// connect to it and a client of those it connects to (RULES.md D1626).
const MEMBER_PURPOSES: [(&[u8], &str); 2] = [(SERVER_AUTH, "serverAuth"), (CLIENT_AUTH, "clientAuth")];

/// An error of the node's settings (SQLCODE -910).
fn refused(why: &str) -> SqlError {
    SqlError::new(Code::Api, format!("[EXTENSION] RULES.md D1625: {why}"))
}

/// An error in taking the files (SQLCODE -915).
fn untaken(why: impl std::fmt::Display) -> SqlError {
    SqlError::new(Code::Io, format!("[EXTENSION] RULES.md D57: cannot take TLS: {why}"))
}

/// The files a member's settings name for it, as they were read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Named {
    /// The PEM file of the chain it presents.
    chain: String,
    /// The PEM file of the chain's key.
    key: String,
    /// Whether they are its own, REPLICATION.TLS_CERTIFICATE and
    /// REPLICATION.TLS_KEY, either set, rather than the server's,
    /// SERVER.TLS_CERTIFICATE and SERVER.TLS_KEY (RULES.md D1625).
    own: bool,
    /// REPLICATION.CA.
    authorities: String,
    /// The groups the links agree keys by, as the server's TLS offers them.
    offer: Offer,
}

impl Named {
    /// The files `db`'s settings name. A change of the server's pair is no
    /// change of them while the member's own is set.
    fn of(db: &Database) -> Named {
        let text = |name| settings::text(db, name);
        let (chain, key) = (text(REPLICATION_TLS_CERTIFICATE), text(REPLICATION_TLS_KEY));
        let own = !chain.is_empty() || !key.is_empty();
        let (chain, key) = if own { (chain, key) } else { (text(TLS_CERTIFICATE), text(TLS_KEY)) };
        Named { chain, key, own, authorities: text(REPLICATION_CA), offer: Offer::of(db) }
    }

    /// The chain and key a member presents.
    ///
    /// # Errors
    ///
    /// SQLCODE -910 if one of its own pair is set without the other, or
    /// the chain, the key or the authorities are not named.
    fn presented(&self) -> Result<(&str, &str)> {
        let named = |file: &String| !file.is_empty();
        if self.own && named(&self.chain) != named(&self.key) {
            return Err(refused("REPLICATION.TLS_CERTIFICATE and REPLICATION.TLS_KEY are set together or not at all"));
        }
        if self.chain.is_empty() || self.key.is_empty() || self.authorities.is_empty() {
            return Err(refused(
                "REPLICATION.TLS is ON, so REPLICATION.CA names the members' authorities, and REPLICATION.TLS_CERTIFICATE and \
                 REPLICATION.TLS_KEY, or else SERVER.TLS_CERTIFICATE and SERVER.TLS_KEY, the certificate and key a member presents",
            ));
        }
        Ok((self.chain.as_str(), self.key.as_str()))
    }
}

/// Refuses `own`, the certificate of the file `chain` a member presents, if
/// it lists extended key usages without serverAuth or clientAuth (RULES.md
/// D1626).
///
/// # Errors
///
/// SQLCODE -915, saying which it lacks, or that they cannot be read.
fn fits_members(chain: &str, own: Option<&CertificateDer<'_>>) -> Result<()> {
    let usage = own.and_then(|c| extended_key_usage(c)).ok_or_else(|| untaken(format!("{chain}: its extensions cannot be read")))?;
    let lacking: Vec<&str> = MEMBER_PURPOSES.iter().filter(|(purpose, _)| !usage.allows(purpose)).map(|(_, name)| *name).collect();
    if lacking.is_empty() {
        return Ok(());
    }
    Err(SqlError::new(
        Code::Io,
        format!(
            "[EXTENSION] RULES.md D1626: the certificate {chain} a member presents lacks the extended key usage {}. A member \
             connects to the others and they to it, so its certificate needs serverAuth and clientAuth both. One for clients \
             alone is SERVER.TLS_CERTIFICATE, and the members' own is set by REPLICATION.TLS_CERTIFICATE and REPLICATION.TLS_KEY",
            lacking.join(" and ")
        ),
    ))
}

/// What a member's links are secured by, taken together.
struct Taken {
    acceptor: TlsAcceptor,
    connector: TlsConnector,
    /// The DER of the certificate it presents, which a node of the cluster
    /// reads the ranges it is bound to from (RULES.md D3590).
    own: Vec<u8>,
}

/// The TLS `named` makes, the file of the chain it presents, and the
/// digest of the file of authorities it took (RULES.md D3525).
///
/// # Errors
///
/// SQLCODE -910 if the files are not named as they should be
/// (`Named::presented`). SQLCODE -915 if one cannot be read or is not what
/// it should be, or the certificate does not serve a member
/// (`fits_members`).
fn take(named: &Named) -> Result<(Taken, (String, String))> {
    let (chain, key) = named.presented()?;
    let (served_chain, served_key) = crate::tls::identity(chain, key).map_err(untaken)?;
    fits_members(chain, served_chain.first())?;
    let own = served_chain.first().map(|c| c.to_vec()).unwrap_or_default();
    let (own_chain, own_key) = (served_chain.clone(), served_key.clone_key());
    let (roots, authorities) = crate::tls::taken_roots(&named.authorities).map_err(untaken)?;
    let acceptor = TlsAcceptor::from(crate::tls::mutual_config((served_chain, served_key), roots.clone(), &named.offer).map_err(untaken)?);
    let connector = TlsConnector::from(crate::tls::presenting_config(roots, (own_chain, own_key), &named.offer).map_err(untaken)?);
    Ok((Taken { acceptor, connector, own }, (chain.to_owned(), authorities.digest)))
}

/// What a lock guards, though a panic poisoned it, because it is replaced
/// whole.
fn whole<T>(locked: std::sync::LockResult<T>) -> T {
    locked.unwrap_or_else(PoisonError::into_inner)
}

/// \[EXTENSION\] The TLS of a member's links, taken again as the module's
/// documentation tells.
pub(super) struct Security {
    /// The database whose settings name its files, and which is told.
    db: Database,
    taken: RwLock<Arc<Taken>>,
    /// The files it last tried to take.
    tried: Mutex<Named>,
}

impl Security {
    /// \[EXTENSION\] The TLS of `db`'s links, as its settings say. It is
    /// none if REPLICATION.TLS is OFF.
    ///
    /// # Errors
    ///
    /// As `take`.
    pub(super) fn of(db: &Database) -> Result<Option<Security>> {
        if settings::text(db, REPLICATION_TLS) == turborel::settings::OFF {
            return Ok(None);
        }
        let named = Named::of(db);
        let (taken, _) = take(&named)?;
        Ok(Some(Security { db: db.clone(), taken: RwLock::new(Arc::new(taken)), tried: Mutex::new(named) }))
    }

    /// What secures a connection another member made, as the files are now.
    pub(super) fn acceptor(&self) -> TlsAcceptor {
        self.current().acceptor.clone()
    }

    /// What secures a connection to another member, as the files are now.
    pub(super) fn connector(&self) -> TlsConnector {
        self.current().connector.clone()
    }

    /// \[EXTENSION\] The DER of the certificate it presents, as the files
    /// are now (RULES.md D3590).
    pub(super) fn own_certificate(&self) -> Vec<u8> {
        self.current().own.clone()
    }

    /// What it is secured by, the files taken again first if the settings
    /// name others than it last tried.
    fn current(&self) -> Arc<Taken> {
        let changed = Named::of(&self.db) != *whole(self.tried.lock());
        if changed {
            self.reload();
        }
        Arc::clone(&*whole(self.taken.read()))
    }

    /// \[EXTENSION\] Takes its files again, as the settings name them, for
    /// the links made after. It is told either way, and keeps what it had
    /// if it fails. It returns whether it took them.
    pub(super) fn reload(&self) -> bool {
        let named = Named::of(&self.db);
        whole(self.tried.lock()).clone_from(&named);
        match take(&named) {
            Ok((taken, (certificate, ca_digest))) => {
                *whole(self.taken.write()) = Arc::new(taken);
                self.db.tell(&Event::TlsReloaded { certificate, ca_digest });
                true
            }
            Err(e) => {
                self.db.tell(&Event::TlsReloadFailed { message: e.msg });
                false
            }
        }
    }
}

#[cfg(test)]
mod tests;
