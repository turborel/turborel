//! TLS by mode over TCP, as the command line names it (RULES.md D3211 to
//! D3213). It is `verify-full` unless a weaker mode is named, and a
//! refusal says how to trust the server or to choose a weaker mode
//! knowingly.

use turborel::db::Database;
use turborel_cli::{Command, Credentials, Options, parse};
use turborel_client::target::Target;

use crate::common::{Pki, Running, pki, secured, start};

/// The options of the command line `args`, besides the connection's to
/// `server` as X, read with no environment.
fn line(server: &Running, args: &[&str]) -> Options {
    let port = server.address.port().to_string();
    let line: Vec<String> = ["-U", "X", "-p", port.as_str()].iter().chain(args).map(|a| (*a).to_owned()).collect();
    let Ok(Command::Run(options)) = parse(&line, &|_| None) else { panic!("{line:?}") };
    *options
}

/// Whether a connection as `options` say is over TLS, or why none is made.
fn over_tls(options: &Options) -> Result<bool, String> {
    turborel_cli::connect(options, || Ok(String::new())).map(|c| c.target().is_some_and(Target::is_tls))
}

/// A server of `pki`, its TLS offered, and a server offering none.
fn servers(pki: &Pki) -> (Database, Running, Database, Running) {
    let (db, plain_db) = (Database::new(), Database::new());
    secured(&db, pki, "ON");
    let (server, plain) = (start(&db, &[]), start(&plain_db, &[]));
    (db, server, plain_db, plain)
}

/// Verifies: [DESIGN] RULES.md D3211, D3213. Given no `--tls-mode`, the
/// command verifies the server's certificate. Its authority trusted by
/// `--tls` and its name the host's, it connects over TLS. A certificate of
/// an authority not trusted, or not of the host's name, is refused, saying
/// to trust its authority by `--tls` or to choose a weaker mode by
/// `--tls-mode`. A server offering no TLS is refused, saying how to reach
/// it over plain TCP knowingly.
#[test]
fn verify_full_is_the_default() {
    let (ours, theirs) = (pki("cli-tls-default"), pki("cli-tls-default-other"));
    let (_db, server, _plain_db, plain) = servers(&ours);
    let (authority, other) = (ours.authority.display().to_string(), theirs.authority.display().to_string());
    assert_eq!(over_tls(&line(&server, &["-h", "localhost", "--tls", &authority])), Ok(true));
    let advised = |told: &str| told.contains("does not verify") && told.contains("--tls FILE") && told.contains("--tls-mode");
    let untrusted = over_tls(&line(&server, &["-h", "localhost", "--tls", &other])).unwrap_err();
    assert!(advised(&untrusted), "{untrusted}");
    let misnamed = over_tls(&line(&server, &["-h", "127.0.0.1", "--tls", &authority])).unwrap_err();
    assert!(advised(&misnamed), "of 127.0.0.1, not localhost: {misnamed}");
    let offered_none = over_tls(&line(&plain, &["-h", "127.0.0.1", "--tls", &authority])).unwrap_err();
    assert!(offered_none.contains("offers no TLS") && offered_none.contains("--tls-mode"), "{offered_none}");
}

/// Verifies: [DESIGN] RULES.md D204, D3211. Each weaker mode, named, is
/// taken. `verify-ca` takes a certificate of another name, its authority
/// trusted. `require` takes one of any authority, over TLS still, and
/// refuses a server offering none. `prefer` connects over TLS where it is
/// offered and over plain TCP where it is not. `disable` connects over
/// plain TCP, to either.
#[test]
fn each_weaker_mode_named_is_taken() {
    let pki = pki("cli-tls-weaker");
    let (_db, server, _plain_db, plain) = servers(&pki);
    let authority = pki.authority.display().to_string();
    let host = ["-h", "127.0.0.1"];
    let mode = |at: &Running, word: &str, more: &[&str]| over_tls(&line(at, &[&host[..], &["--tls-mode", word][..], more].concat()));
    assert_eq!(mode(&server, "verify-ca", &["--tls", &authority]), Ok(true), "another name");
    assert_eq!(mode(&server, "require", &[]), Ok(true), "no authority trusted");
    assert!(mode(&plain, "require", &[]).is_err(), "no TLS offered");
    assert_eq!(mode(&server, "prefer", &[]), Ok(true));
    assert_eq!(mode(&plain, "prefer", &[]), Ok(false), "plain TCP, as no TLS is offered");
    assert_eq!(mode(&server, "disable", &[]), Ok(false));
    assert_eq!(mode(&plain, "disable", &[]), Ok(false));
}

/// Verifies: [DESIGN] RULES.md D3212. A password proved over TLS of the
/// default mode binds its channel, and the server takes it bound.
/// `--channel-binding require` with no password is refused before any
/// connection (SQLSTATE 28000), as no other mechanism binds one.
#[test]
fn a_password_over_verified_tls_binds_its_channel() {
    let pki = pki("cli-tls-binding");
    let (_db, server) = crate::sessions::with_passwords(&pki);
    let authority = pki.authority.display().to_string();
    let mut given = line(&server, &["-h", "localhost", "--tls", &authority]);
    given.user = "ann".into();
    given.credentials = Credentials::Ask;
    assert_eq!(turborel_cli::connect(&given, || Ok("ann's".into())).unwrap().authorization(), "ANN");
    let unbindable = line(&server, &["-h", "localhost", "--tls", &authority, "--channel-binding", "require"]);
    let refused = turborel_cli::connect(&unbindable, || panic!("no password")).err().unwrap();
    assert!(refused.contains("SQLSTATE 28000") && refused.contains("channel binding is required"), "{refused}");
}
