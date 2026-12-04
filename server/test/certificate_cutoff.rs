//! A user's certificate cutoff over the wire (RULES.md D3020 to D3023).
//! Once its owner sets CARL's cutoff, CARL's certificate issued before it
//! is refused at sign-in with SQLSTATE 28T01, and one issued after it signs
//! CARL in, before the database is opened again from its files and after.
//! Each certificate is one the test's own authority issues as it runs.

use std::path::Path;
use std::sync::Arc;

use turborel::db::{Database, OpenOptions, SignIn, UserLimits};
use turborel::disk::io::{FileSystem, OsFileSystem};
use turborel_client::connection::{Certificate, Password};
use turborel_client::tls;
use turborel_client::tls::identity::Identity;
use turborel_server::password::Pbkdf2;
use turborel_test_support::tls::{Day, client_in_memory};

use crate::common::{FEW_ITERATIONS, Pki, Running, Scratch, pki};
use crate::sign_in::served;

/// The first day of CARL's certificate issued before the cutoff.
const OLD: Day = (2024, 1, 1);
/// The first day of CARL's certificate issued after it.
const NEW: Day = (2024, 7, 1);
/// The last day of each.
const END: Day = (2099, 12, 31);
/// The cutoff the owner sets, between the two.
const CUTOFF: &str = "ALTER USER carl REFUSE CERTIFICATES ISSUED BEFORE TIMESTAMP '2024-03-01 00:00:00'";

/// A database kept in files at `dir`, opened.
fn opened(dir: &Path) -> Database {
    let db = Database::new();
    let fs: Arc<dyn FileSystem> = Arc::new(OsFileSystem);
    db.open_files(&fs, dir, &OpenOptions::default()).unwrap();
    db
}

/// The outcome of CARL's login by a certificate `pki`'s authority issued
/// him valid from `from`, held in memory: the user it signed in as, or the
/// refusal whole, its SQLSTATE, SQLCODE and words.
fn by_certificate_of(server: &Running, pki: &Pki, from: Day) -> Result<String, String> {
    let held = client_in_memory(pki, "carl", Some((from, END)));
    let identity = Identity::from_pem(held.chain_pem.as_bytes(), held.key_pem.as_bytes()).unwrap();
    let config = tls::presenting_identity(tls::roots(Some(&pki.authority), false).unwrap(), &identity).unwrap();
    let signed = tls::connect(server.address, ("localhost", &config), "carl", &mut Certificate);
    signed.map(|c| c.authorization().to_owned()).map_err(|e| format!("{} {} {}", e.sqlstate, e.sqlcode, e.message))
}

/// Runs `sql` as PAT, the owner, by password over TLS.
fn as_owner(server: &Running, pki: &Pki, sql: &str) {
    let config = tls::trusting(&pki.authority).unwrap();
    let mut owner = tls::connect(server.address, ("localhost", &config), "pat", &mut Password("pat's".into())).unwrap();
    owner.query(sql).unwrap();
    owner.terminate().unwrap();
}

/// The refusal of CARL's certificate issued before his cutoff.
const SUPERSEDED: &str = "28T01 -919 the certificate was issued before CARL's cutoff";

/// Verifies: [EXTENSION] RULES.md D3020, D3021, D3023. With no cutoff,
/// CARL's certificates issued on either day sign him in. Once PAT, the
/// owner, sets his cutoff over the wire, the one issued before it is
/// refused with SQLSTATE 28T01 and SQLCODE -919, saying so, and the one
/// issued after it signs him in. Both hold once the database, kept in
/// files, is opened again and served. REFUSE NO CERTIFICATES takes the
/// older certificate again.
#[test]
fn a_certificate_issued_before_the_cutoff_is_refused_at_sign_in() {
    let pki = pki("certificate-cutoff");
    let scratch = Scratch::new("certificate-cutoff");
    let dir = scratch.path("db");
    let db = opened(&dir);
    db.create_user("PAT", Pbkdf2::new(FEW_ITERATIONS).make("pat's").unwrap().as_bytes()).unwrap();
    db.create_user_signing_in("CARL", (b"", SignIn::Certificate), UserLimits::default()).unwrap();
    let server = served(&db, &pki);
    assert_eq!(by_certificate_of(&server, &pki, OLD), Ok("CARL".to_owned()), "no cutoff yet");
    as_owner(&server, &pki, CUTOFF);
    assert_eq!(by_certificate_of(&server, &pki, OLD), Err(SUPERSEDED.to_owned()));
    assert_eq!(by_certificate_of(&server, &pki, NEW), Ok("CARL".to_owned()));
    server.stop();
    db.close().unwrap();
    let again = opened(&dir);
    let server = served(&again, &pki);
    assert_eq!(by_certificate_of(&server, &pki, OLD), Err(SUPERSEDED.to_owned()), "kept");
    assert_eq!(by_certificate_of(&server, &pki, NEW), Ok("CARL".to_owned()));
    as_owner(&server, &pki, "ALTER USER carl REFUSE NO CERTIFICATES");
    assert_eq!(by_certificate_of(&server, &pki, OLD), Ok("CARL".to_owned()), "taken away");
    server.stop();
    again.close().unwrap();
}
