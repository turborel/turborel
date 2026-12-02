//! How a user signs in (RULES.md D2730 to D2736), over the wire. A
//! certificate signs in only a user that takes one, and a password only a
//! user that takes one, by every mechanism of passwords the server offers.
//! Each refusal is that of a wrong proof, the same bytes, before a database
//! is opened again and after.

use std::io::Read;
use std::path::Path;
use std::sync::Arc;

use turborel::db::{Database, OpenOptions, SignIn, UserLimits};
use turborel::disk::io::{FileSystem, OsFileSystem};
use turborel::value::Value;
use turborel_client::Failure;
use turborel_client::connection::{self, Certificate, Password};
use turborel_client::scram::Scram;
use turborel_client::tls;
use turborel_protocol::scram::Client;
use turborel_protocol::{HEADER, Reply, Request, header};
use turborel_server::auth::Authenticator;
use turborel_server::certificate::Certificate as Certified;
use turborel_server::password::{self as pbkdf2, Pbkdf2};
use turborel_server::scram::{MECHANISM, Scram as Scrammed};
use turborel_server::settings::{LOGIN_DELAY_MS, PASSWORD_ITERATIONS, SCRAM_WITHOUT_TLS, TLS_CLIENT_CA};

use crate::common::{FEW_ITERATIONS, Pki, Running, Scratch, client_certificate, pki, secured, set, start_with, state};

/// Each user, how it is made, and its password. PAT signs in by password,
/// CARL by certificate, his password dropped as he was changed to it, and
/// EVE by either.
const USERS: [(&str, &str); 3] = [("PAT", "pat's"), ("CARL", "carl's"), ("EVE", "eve's")];

/// Makes PAT, CARL and EVE in `db`, each first by password, and then CARL
/// signing in by certificate and EVE by either (RULES.md D2735).
fn made(db: &Database, credentials: &Pbkdf2) {
    for (user, password) in USERS {
        db.create_user(user, credentials.make(password).unwrap().as_bytes()).unwrap();
    }
    db.set_sign_in("CARL", SignIn::Certificate, None).unwrap();
    db.set_sign_in("EVE", SignIn::PasswordOrCertificate, None).unwrap();
}

/// A server of `db`, its TLS offered by `pki`, asking for certificates of
/// `pki`'s authority, taking `password`, `scram-sha-256` (in the clear
/// too, so a test speaks it by hand), `scram-sha-256-plus` and
/// `certificate`, each failure unslowed.
pub(crate) fn served(db: &Database, pki: &Pki) -> Running {
    secured(db, pki, "ON");
    set(db, PASSWORD_ITERATIONS, i128::from(FEW_ITERATIONS.get()));
    db.set_setting(TLS_CLIENT_CA, &Value::Char(pki.authority.display().to_string().into())).unwrap();
    db.set_setting(SCRAM_WITHOUT_TLS, &Value::Char("ON".into())).unwrap();
    let credentials = Pbkdf2::new(FEW_ITERATIONS);
    let scram = Scrammed::new(db.clone(), &credentials).unwrap();
    let mechanisms: Vec<Arc<dyn Authenticator>> = vec![
        Arc::new(pbkdf2::Password::new(db.clone(), &credentials).unwrap()),
        Arc::new(scram.plus()),
        Arc::new(scram),
        Arc::new(Certified::new(db.clone())),
    ];
    start_with(db, &[(LOGIN_DELAY_MS, 0)], mechanisms)
}

/// A database kept in files at `dir`, opened.
fn opened(dir: &Path) -> Database {
    let db = Database::new();
    let fs: Arc<dyn FileSystem> = Arc::new(OsFileSystem);
    db.open_files(&fs, dir, &OpenOptions::default()).unwrap();
    db
}

/// A refusal whole, as the client reads it, its SQLSTATE, SQLCODE and
/// words.
fn told(e: &Failure) -> String {
    format!("{} {} {}", e.sqlstate, e.sqlcode, e.message)
}

/// The outcome of a login as `user` by the certificate of the common name
/// `name` `pki`'s authority issued: the user it signed in as, or the
/// refusal whole, as the client reads it.
pub(crate) fn by_certificate(server: &Running, pki: &Pki, (name, user): (&str, &str)) -> Result<String, String> {
    let identity = client_certificate(pki, name);
    let config = tls::presenting(&pki.authority, (&identity.chain, &identity.key)).unwrap();
    let signed = tls::connect(server.address, ("localhost", &config), user, &mut Certificate);
    signed.map(|c| c.authorization().to_owned()).map_err(|e| told(&e))
}

/// The outcomes of a login as `user` with `password` by `password` over
/// TLS, `scram-sha-256-plus` over TLS and `scram-sha-256` in the clear,
/// each the user it signed in as or the refusal whole.
fn by_password(server: &Running, pki: &Pki, (user, password): (&str, &str)) -> [Result<String, String>; 3] {
    let config = tls::trusting(&pki.authority).unwrap();
    let plain = tls::connect(server.address, ("localhost", &config), user, &mut Password(password.to_owned()));
    let plus = tls::connect(server.address, ("localhost", &config), user, &mut Scram::new(password));
    let clear = connection::connect(server.address, user, &mut Scram::new(password).in_the_clear());
    [
        plain.map(|c| c.authorization().to_owned()).map_err(|e| told(&e)),
        plus.map(|c| c.authorization().to_owned()).map_err(|e| told(&e)),
        clear.map(|c| c.authorization().to_owned()).map_err(|e| told(&e)),
    ]
}

/// The bytes of the reply that ends an exchange of `scram-sha-256` spoken
/// by hand in the clear as `user` with `password`, its proof sent.
fn refused_bytes(server: &Running, (user, password): (&str, &str)) -> Vec<u8> {
    let mut raw = server.raw();
    let mut client = Client::new("", password);
    raw.send(&Request::Hello {
        version: turborel_protocol::VERSION,
        user: user.into(),
        mechanism: MECHANISM.into(),
        initial: client.first("abcdefgh"),
        capabilities: vec![],
        attributes: Vec::new(),
        database: None,
        role: None,
    });
    let Some(Reply::Challenge(server_first)) = raw.receive() else { panic!("no server-first") };
    raw.send(&Request::Answer(client.answer(&server_first).unwrap()));
    let mut head = [0_u8; HEADER];
    raw.0.read_exact(&mut head).unwrap();
    let (_, length) = header(head, u32::MAX).unwrap();
    let mut body = vec![0_u8; length];
    raw.0.read_exact(&mut body).unwrap();
    [head.to_vec(), body].concat()
}

/// Checks every way of signing in against `server`, of PAT, CARL and EVE.
fn checked(server: &Running, pki: &Pki) {
    let another = by_certificate(server, pki, ("carl", "eve")).unwrap_err();
    assert!(another.contains("28000") && another.contains("the certificate is not of the user named"), "{another}");
    assert_eq!(by_certificate(server, pki, ("pat", "pat")), Err(another), "a password user, as another's certificate");
    assert_eq!(by_certificate(server, pki, ("carl", "carl")), Ok("CARL".to_owned()));
    assert_eq!(by_certificate(server, pki, ("eve", "eve")), Ok("EVE".to_owned()));
    let wrong = by_password(server, pki, ("pat", "not pat's"));
    for (n, refused) in wrong.iter().enumerate() {
        let refused = refused.as_ref().unwrap_err();
        assert!(refused.contains("28000") && refused.contains("the user or the password is wrong"), "{n}: {refused}");
    }
    assert_eq!(by_password(server, pki, ("carl", "carl's")), wrong, "a certificate user, as a wrong password, by every mechanism");
    assert_eq!(by_password(server, pki, ("pat", "pat's")), [Ok("PAT".to_owned()), Ok("PAT".to_owned()), Ok("PAT".to_owned())]);
    assert_eq!(by_password(server, pki, ("eve", "eve's")), [Ok("EVE".to_owned()), Ok("EVE".to_owned()), Ok("EVE".to_owned())]);
    let bytes = refused_bytes(server, ("pat", "not pat's"));
    assert_eq!(refused_bytes(server, ("carl", "carl's")), bytes, "the same bytes on the wire");
    assert_eq!(refused_bytes(server, ("nobody", "x")), bytes, "as a user not there");
}

/// Verifies: [EXTENSION] RULES.md D2730, D2732, D2733, D2735. A trusted
/// certificate naming a user that signs in by password alone is refused,
/// as one naming another user is, the same SQLSTATE 28000, SQLCODE and
/// words. A password of a user that signs in by certificate alone, the one
/// it had before it was changed so, is refused by `password`,
/// `scram-sha-256-plus` and `scram-sha-256` as a wrong password is, and
/// the reply that refuses it is the same bytes on the wire as that of a
/// wrong password and of a user not there. A user that signs in by either
/// is taken by both, and a password user by its password. All of it holds
/// again once the database, kept in files, is opened again and served.
#[test]
fn each_user_signs_in_only_by_its_own_mechanisms() {
    let pki = pki("sign-in");
    let scratch = Scratch::new("sign-in");
    let dir = scratch.path("db");
    let db = opened(&dir);
    made(&db, &Pbkdf2::new(FEW_ITERATIONS));
    let server = served(&db, &pki);
    checked(&server, &pki);
    server.stop();
    db.close().unwrap();
    let again = opened(&dir);
    assert_eq!(again.sign_in("CARL").unwrap(), Some(SignIn::Certificate), "kept");
    let server = served(&again, &pki);
    checked(&server, &pki);
    server.stop();
    again.close().unwrap();
}

/// Verifies: [EXTENSION] RULES.md D2734, D2735; [DESIGN] RULES.md D43. Over
/// the wire, the owner creates a user that signs in by certificate, which a
/// certificate then signs in and no password does, and changes it to sign
/// in by password, given in the same statement, which a password then
/// signs in and no certificate does. Changed to PASSWORD without one, it is
/// refused (SQLCODE -103) while it has no password.
#[test]
fn the_owner_changes_how_a_user_signs_in_over_the_wire() {
    let pki = pki("sign-in-sql");
    let db = Database::new();
    let credentials = Pbkdf2::new(FEW_ITERATIONS);
    db.create_user_signing_in("OWNER", (credentials.make("owner's").unwrap().as_bytes(), SignIn::Password), UserLimits::default()).unwrap();
    let server = served(&db, &pki);
    let config = tls::trusting(&pki.authority).unwrap();
    let mut owner = tls::connect(server.address, ("localhost", &config), "owner", &mut Password("owner's".into())).unwrap();
    owner.query("CREATE USER zed CERTIFICATE").unwrap();
    assert_eq!(by_certificate(&server, &pki, ("zed", "zed")), Ok("ZED".to_owned()));
    let refused = owner.query("ALTER USER zed SIGN IN BY PASSWORD").unwrap_err();
    assert_eq!(state(&refused), ("42000", -103), "{refused}");
    owner.query("ALTER USER zed SIGN IN BY PASSWORD 'zed''s'").unwrap();
    assert_eq!(by_password(&server, &pki, ("zed", "zed's"))[0], Ok("ZED".to_owned()));
    assert!(by_certificate(&server, &pki, ("zed", "zed")).is_err(), "no certificate now");
    owner.terminate().unwrap();
    server.stop();
}
