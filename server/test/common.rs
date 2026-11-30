//! Fixtures and helpers shared by the server's tests.

pub mod debugged;

use turborel_client::connection::{self, Connection, Trust};
use turborel_client::tls;

#[cfg(any(unix, windows))]
pub use turborel_test_support::Scratch;
pub use turborel_test_support::client::{done, rows, state};
pub use turborel_test_support::server::{Running, set, start, start_with};

/// The fewest iterations SERVER.PASSWORD_ITERATIONS takes, so the tests'
/// verifiers are quick to make.
pub const FEW_ITERATIONS: std::num::NonZeroU32 = turborel_server::settings::MIN_PASSWORD_ITERATIONS;
pub use turborel_test_support::tls::{Pki, client_certificate, ed25519_certificate, pki, secured};

/// A connection over TLS to `server` as X, trusting `pki`'s authority.
pub fn over_tls(server: &Running, pki: &Pki, name: &str) -> connection::Result<Connection<tls::TlsStream>> {
    let config = tls::trusting(&pki.authority).unwrap();
    tls::connect(server.address, (name, &config), "X", &mut Trust)
}

/// The workers a server of `db` shows busy, as its owner `owner` reads
/// them in INFORMATION_SCHEMA.SERVER through a session of its own,
/// embedded. No connection to the server, nor a worker of its, is taken.
pub fn busy(db: &turborel::db::Database, owner: &str) -> String {
    let session = db.session(owner);
    let mut cursor = session.open_cursor("SELECT WORKERS_BUSY FROM INFORMATION_SCHEMA.SERVER").unwrap();
    let row = cursor.fetch().unwrap().unwrap();
    drop(cursor);
    session.rollback().unwrap();
    row[0].to_string()
}

/// A sink that keeps every event, as `Debug` shows it.
#[derive(Clone, Default)]
pub struct Kept(std::sync::Arc<std::sync::Mutex<Vec<String>>>);

impl turborel::diagnostics::Diagnostics for Kept {
    fn event(&self, event: &turborel::diagnostics::Event) {
        self.0.lock().unwrap().push(format!("{event:?}"));
    }
}

impl Kept {
    /// The events kept whose `Debug` begins with `kind`.
    pub fn of(&self, kind: &str) -> Vec<String> {
        self.0.lock().unwrap().iter().filter(|e| e.starts_with(kind)).cloned().collect()
    }

    /// Every event kept.
    pub fn all(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
}
