//! Sessions. Statements run over a connection to a server, their results
//! are shown, and their failures told.

use std::io;
use std::num::NonZeroU32;
use std::sync::Arc;

use turborel::db::{Database, SignIn, UserLimits};
use turborel::value::Value;
use turborel_cli::{Credentials, Dialer, Input, Io, MORE, PROMPT, Screen, Server, Terminal, Tls};
use turborel_client::agent::Agent;
use turborel_client::connection::Password;
use turborel_client::settings::TlsOffer;
use turborel_server::certificate::Certificate;
use turborel_server::password::Pbkdf2;
use turborel_server::scram::Scram;
use turborel_server::settings::TLS_CLIENT_CA;

use crate::common::{Closed, Running, Scratch, client_certificate, command, options, pki, ran, secured, start, start_with};

/// A server of a database where X has table T, holding 1 and 2.
fn served() -> (Database, Running) {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER, S CHARACTER(5))").unwrap();
    let server = start(&db, &[]);
    (db, server)
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §20.1]; [DESIGN] RULES.md D46. Each
/// statement given runs, in order. A query's rows are shown as a table,
/// its columns as wide as their types or names, a number's aligned right
/// with its name. A null is shown as asked. Another statement's completion
/// is said as OK, OK with a warning's SQLSTATE [ISO/IEC 9075:1992 §11.37
/// GR8], or no data.
#[test]
fn statements_run_and_show_their_results() {
    let (_db, server) = served();
    let mut given = options(
        &server,
        vec![
            command("INSERT INTO T VALUES (1, 'a'); INSERT INTO T VALUES (2, NULL)"),
            command("DELETE FROM T WHERE K = 9;SELECT K, S FROM T ORDER BY K"),
            command("REVOKE SELECT ON T FROM NOBODY CASCADE"),
        ],
    );
    given.null = "-".into();
    let run = ran(&given, "", false);
    assert!(run.succeeded, "{}", run.err);
    assert_eq!(
        run.out,
        "OK\nOK\nno data\n            K | S\n--------------+-------\n            1 | a\n            2 | -\n(2 rows)\nOK, with a warning: SQLSTATE 01006\n"
    );
    assert_eq!(run.err, "");
}

/// Verifies: [EXTENSION] [ISO/IEC 9075-2:2023 §6.49, §7.1]; [DESIGN] RULES.md D46. An
/// array and a row are shown as their text, a column of either as wide
/// as its type's values, each element or field as its literal, a null
/// array shown as asked, a null field as NULL.
#[test]
fn arrays_and_rows_are_shown_as_their_text() {
    let (_db, server) = served();
    let mut given = options(
        &server,
        vec![
            command("INSERT INTO T VALUES (1, 'a'); INSERT INTO T VALUES (2, NULL)"),
            command("SELECT ARRAY[K, 2] AS A, ROW(K, S) AS R, NULLIF(ARRAY[K], ARRAY[2]) AS N, K FROM T ORDER BY K"),
        ],
    );
    given.null = "-".into();
    let run = ran(&given, "", false);
    assert!(run.succeeded, "{}", run.err);
    assert_eq!(
        run.out,
        "OK\nOK\n A                                   | R                          | N                     |            K\n-------------------------------------+----------------------------+-----------------------+--------------\n ARRAY[1, 2]                         | ROW(1, 'a    ')            | ARRAY[1]              |            1\n ARRAY[2, 2]                         | ROW(2, NULL)               | -                     |            2\n(2 rows)\n"
    );
    assert_eq!(run.err, "");
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §6.5 GR1b, §6.10 GR5c ii,
/// §22.1]; [DESIGN] RULES.md D46. A warning an expression raises is shown
/// as other warnings are. It is OK with a warning's SQLSTATE, or, of a
/// query, after its count of rows.
#[test]
fn the_warnings_of_expressions_are_shown() {
    let (_db, server) = served();
    let given = options(
        &server,
        vec![command("INSERT INTO T VALUES (1, CAST('abcdef' AS CHAR(5))), (2, NULL); SELECT COUNT(S) FROM T; SELECT COUNT(*) FROM T")],
    );
    let run = ran(&given, "", false);
    assert!(run.succeeded, "{}", run.err);
    let shown: Vec<&str> = run.out.lines().filter(|line| !line.is_empty() && !line.starts_with(' ') && !line.starts_with('-')).collect();
    assert_eq!(shown, ["OK, with a warning: SQLSTATE 01004", "(1 row, with a warning: SQLSTATE 01003)", "(1 row)"]);
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §20.1]; [DESIGN] RULES.md D46. A statement
/// that fails is told, and the run goes on, then fails. With
/// `--stop-on-error`, it stops there.
#[test]
fn a_failure_is_told_and_the_run_goes_on() {
    let (_db, server) = served();
    let mut given = options(&server, vec![command("SELECT K FROM NOWHERE; SELECT COUNT(*) FROM T")]);
    let run = ran(&given, "", false);
    assert!(!run.succeeded);
    assert!(run.err.starts_with("turborel: SQLCODE -"), "{}", run.err);
    assert!(run.out.contains("(1 row)"), "went on: {}", run.out);
    given.stop_on_error = true;
    let stopped = ran(&given, "", false);
    assert_eq!((stopped.succeeded, stopped.out.as_str()), (false, ""), "stopped");
}

/// Verifies: [EXTENSION] [ISO/IEC 9075:1992 §5.2]; [DESIGN] RULES.md D46. A file's
/// statements run, its last needing no semicolon, a comment's ignored. A
/// file that cannot be read ends the run.
#[test]
fn a_file_is_run() {
    let (_db, server) = served();
    let scratch = Scratch::new("cli-file");
    let file = scratch.path("a.sql");
    std::fs::write(
        &file,
        "-- two rows; then a count\nINSERT INTO T VALUES (1, 'a');\nINSERT INTO T\n  VALUES (2, 'b');\nSELECT COUNT(*) FROM T",
    )
    .unwrap();
    let run = ran(&options(&server, vec![Input::File(file)]), "", false);
    assert!(run.succeeded, "{}", run.err);
    assert!(run.out.starts_with("OK\nOK\n") && run.out.ends_with("2\n(1 row)\n"), "{}", run.out);
    let missing = ran(&options(&server, vec![Input::File(scratch.path("none.sql")), command("SELECT K FROM T")]), "", false);
    assert!(!missing.succeeded);
    assert!(missing.err.starts_with("turborel: cannot read "), "{}", missing.err);
    assert_eq!(missing.out, "", "ended the run");
}

/// Verifies: [DESIGN] RULES.md D46. Typed statements are prompted for, a
/// statement's rest by a prompt of its own. A failure does not end what is
/// typed, nor does a statement canceled. Standard input not typed is read
/// without prompts.
#[test]
fn typed_statements_are_prompted_for() {
    let (_db, server) = served();
    let mut given = options(&server, vec![Input::Standard]);
    given.stop_on_error = true;
    let run = ran(&given, "SELECT K FROM NOWHERE;\nINSERT INTO T\nVALUES (1, 'a');\n", true);
    assert!(!run.succeeded);
    assert_eq!(run.out, format!("{PROMPT}{PROMPT}{MORE}OK\n{PROMPT}\n"));
    let piped = ran(&given, "INSERT INTO T VALUES (2, 'b')", false);
    assert_eq!((piped.succeeded, piped.out.as_str()), (true, "OK\n"));
}

/// Verifies: [DESIGN] RULES.md D42, D46. Once the connection is lost, the
/// run ends, saying why. Results that cannot be written end it too.
#[test]
fn a_run_ends_when_it_cannot_go_on() {
    let (_db, server) = served();
    let given = options(&server, vec![command("SELECT K FROM T; SELECT K FROM T")]);
    let mut connection = turborel_cli::connect(&given, || Ok(String::new())).unwrap();
    let mut err = Vec::new();
    let io = Io { input: &mut io::empty(), typed: false, out: &mut Closed, err: &mut err, interrupts: None, terminal: Terminal::default() };
    assert!(!turborel_cli::run(&mut connection, &given, io));
    assert_eq!(String::from_utf8(err).unwrap(), "turborel: cannot write: closed\n", "once");
    let mut typed = Vec::new();
    let io = Io {
        input: &mut "SELECT K FROM T;".as_bytes(),
        typed: true,
        out: &mut Closed,
        err: &mut typed,
        interrupts: None,
        terminal: Terminal::default(),
    };
    assert!(!turborel_cli::run(&mut connection, &options(&server, vec![Input::Standard]), io));
    assert_eq!(String::from_utf8(typed).unwrap(), "turborel: cannot write: closed\n", "not even prompted");
    server.stop();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let io = Io { input: &mut io::empty(), typed: false, out: &mut out, err: &mut err, interrupts: None, terminal: Terminal::default() };
    assert!(!turborel_cli::run(&mut connection, &given, io));
    let told = String::from_utf8(err).unwrap();
    assert_eq!(told.lines().count(), 1, "ended: {told}");
    assert!(told.contains("SQLSTATE 08006"), "{told}");
}

/// A server of `pki`, its TLS offered, its clients' certificates of
/// `pki`'s authority taken, where ANN's password is "ann's", proved by
/// SCRAM-SHA-256 or a certificate beside trust, as ANN signs in by
/// either (RULES.md D2730); at a Unix socket or named pipe too.
pub fn with_passwords(pki: &crate::common::Pki) -> (Database, Running) {
    let db = Database::new();
    secured(&db, pki, "ON");
    db.set_setting(TLS_CLIENT_CA, &Value::Char(pki.authority.display().to_string().into())).unwrap();
    let made = Pbkdf2::new(NonZeroU32::new(10_000).unwrap());
    let either = (made.make("ann's").unwrap().into_bytes(), SignIn::PasswordOrCertificate);
    db.create_user_signing_in("ANN", (&either.0, either.1), UserLimits::default()).unwrap();
    #[cfg(any(unix, windows))]
    db.set_setting(turborel_server::settings::SOCKET, &Value::Char(pki.scratch.socket("s").display().to_string().into())).unwrap();
    let scram = Scram::new(db.clone(), &made).unwrap();
    let server = start_with(&db, &[], vec![Arc::new(scram.plus()), Arc::new(scram), Arc::new(Certificate::new(db.clone()))]);
    (db, server)
}

/// Verifies: [DESIGN] RULES.md D26, D43, D46. A user proves who they are by
/// a password, typed or from the environment, by SCRAM-SHA-256, over TLS,
/// the server's certificate checked against its name, or over a Unix
/// socket or named pipe. A wrong one is refused, saying why. Over plain
/// TCP nothing is sent, the client refusing (SQLSTATE 28000) before it
/// asks for the password, saying to use TLS, a Unix socket or a named
/// pipe, and the options that do. Without a password, a certificate presented
/// proves the user its common name names.
#[test]
fn a_password_is_sent_securely() {
    let pki = pki("cli-passwords");
    let (_db, server) = with_passwords(&pki);
    let mut given = options(&server, vec![command("SELECT 1 FROM T")]);
    given.user = "ann".into();
    given.credentials = Credentials::Ask;
    let tls = Tls {
        roots: Some(pki.authority.clone()),
        system: false,
        name: Some("localhost".into()),
        identity: None,
        offer: TlsOffer::default(),
    };
    given.server = Server::Tcp { host: "127.0.0.1".into(), port: server.address.port(), tls: Some(tls) };
    let connection = turborel_cli::connect(&given, || Ok("ann's".into())).unwrap();
    assert_eq!(connection.authorization(), "ANN");
    let port = server.address.port();
    assert!(turborel_cli::banner(&given, &connection).contains(&format!("at 127.0.0.1:{port} over TLS, as ANN.")));
    connection.terminate().unwrap();
    let wrong = turborel_cli::connect(&given, || Ok("bob's".into())).err().unwrap();
    assert!(wrong.contains("SQLSTATE 28000"), "{wrong}");
    let untyped = turborel_cli::connect(&given, || Err(io::Error::other("no terminal"))).err().unwrap();
    assert_eq!(untyped, "cannot read the password: no terminal");
    given.credentials = Credentials::Given(Password("ann's".into()));
    given.server = Server::Tcp { host: "127.0.0.1".into(), port: server.address.port(), tls: None };
    let clear = turborel_cli::connect(&given, || panic!("not typed")).err().unwrap();
    assert!(clear.contains("SQLSTATE 28000") && clear.contains("TLS, a Unix socket or a named pipe, never over plain TCP"), "{clear}");
    given.credentials = Credentials::Ask;
    let unasked = turborel_cli::connect(&given, || panic!("not asked for")).err().unwrap();
    assert!(unasked.contains("SQLSTATE 28000") && unasked.contains("--socket PATH"), "{unasked}");
    given.credentials = Credentials::Given(Password("ann's".into()));
    #[cfg(any(unix, windows))]
    {
        given.server = Server::Socket(pki.scratch.socket("s"));
        let local = turborel_cli::connect(&given, || panic!("not typed")).unwrap();
        assert_eq!(local.authorization(), "ANN");
        assert!(turborel_cli::banner(&given, &local).contains(&format!("at the socket {}, as ANN.", pki.scratch.socket("s").display())));
    }
    let tls = Tls { roots: Some(pki.authority.clone()), system: false, name: None, identity: None, offer: TlsOffer::default() };
    given.server = Server::Tcp { host: "localhost".into(), port: server.address.port(), tls: Some(tls) };
    assert_eq!(turborel_cli::connect(&given, || panic!("not typed")).unwrap().authorization(), "ANN", "named as the host");
    let ann = client_certificate(&pki, "ann");
    let tls = Tls {
        roots: Some(pki.authority.clone()),
        system: false,
        name: None,
        identity: Some((ann.chain, ann.key)),
        offer: TlsOffer::default(),
    };
    given.server = Server::Tcp { host: "localhost".into(), port: server.address.port(), tls: Some(tls) };
    given.credentials = Credentials::Certificate;
    assert_eq!(turborel_cli::connect(&given, || panic!("not typed")).unwrap().authorization(), "ANN", "by its certificate");
}

/// Verifies: [DESIGN] RULES.md D46. A server that cannot be reached, a
/// host that cannot be found, certificates that cannot be read, and TLS
/// trusting no authority are each told.
#[test]
fn a_server_not_reached_is_told() {
    let (_db, server) = served();
    let mut given = options(&server, vec![]);
    // A port the system gave a listener now closed, so nothing listens on
    // it, whatever the host serves on its fixed ports.
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    given.server = Server::Tcp { host: "127.0.0.1".into(), port, tls: None };
    let unreached = turborel_cli::connect(&given, || Ok(String::new())).err().unwrap();
    assert!(unreached.contains("cannot connect"), "{unreached}");
    given.server = Server::Tcp { host: "no-such-host.invalid".into(), port: 1, tls: None };
    assert!(turborel_cli::connect(&given, || Ok(String::new())).err().unwrap().starts_with("cannot find no-such-host.invalid"));
    let scratch = Scratch::new("cli-roots");
    let tls = Tls { roots: Some(scratch.path("none.pem")), system: false, name: None, identity: None, offer: TlsOffer::default() };
    given.server = Server::Tcp { host: "127.0.0.1".into(), port, tls: Some(tls) };
    assert!(turborel_cli::connect(&given, || Ok(String::new())).err().unwrap().contains("cannot read"));
    let tls = Tls { roots: None, system: false, name: None, identity: None, offer: TlsOffer::default() };
    given.server = Server::Tcp { host: "127.0.0.1".into(), port, tls: Some(tls) };
    let untrusting = turborel_cli::connect(&given, || Ok(String::new())).err().unwrap();
    assert!(untrusting.contains("no certificate authority is trusted"), "{untrusting}");
}

/// Verifies: [DESIGN] RULES.md D45, D46. A typed session begins with a
/// banner. It shows the client's version, its copyright and licence, the
/// server's product and version, as Ready gives them, where it is, and as
/// whom.
#[test]
fn a_typed_session_begins_with_a_banner() {
    let (_db, server) = served();
    let given = options(&server, vec![]);
    let connection = turborel_cli::connect(&given, || Ok(String::new())).unwrap();
    assert_eq!(connection.server(), turborel::product());
    let port = server.address.port();
    let expected = format!(
        "{}, the command-line client\nCopyright 2026, Turborel Inc.\nDistributed under the BSD-2-Clause Plus Patent License.\n\n\
         Connected to {} at 127.0.0.1:{port}, as X.\n",
        turborel::product(),
        turborel::product(),
    );
    assert!(turborel_cli::banner(&given, &connection).starts_with(&expected));
}

/// Verifies: [DESIGN] RULES.md D187, D190, D215, D217, D240. Typed at a
/// screen, the prompt shows the catalog, the owner and the schema the
/// server's session status told, with no statement. Each statement's
/// line shows the server's time beside the round trip, its waits split
/// out. A warning a statement raised is told as a notice, with its
/// SQLSTATE and message, but the one it completed with, which its result
/// names.
#[test]
fn the_server_tells_the_prompt_its_times_and_its_notices() {
    let (db, server) = served();
    db.schema("CREATE SCHEMA AUTHORIZATION Y").unwrap();
    let given = options(&server, vec![Input::Standard]);
    let connection = turborel_cli::connect(&given, || Ok(String::new())).unwrap();
    let mut agent = Agent::connected(Dialer::new(given.clone(), Box::new(|| Ok(String::new()))), connection);
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let text = "\\set PROMPT '%n@%c%#%s: '\nSET SCHEMA 'Y';\n\
                BEGIN SIGNAL SQLSTATE '01H01' SET MESSAGE_TEXT = 'careful'; SIGNAL SQLSTATE '01H02' SET MESSAGE_TEXT = 'later'; END;\n";
    let terminal = Terminal { screen: Some(Screen { width: 200, height: 1000 }), ..Terminal::default() };
    let io = Io { input: &mut text.as_bytes(), typed: true, out: &mut out, err: &mut err, interrupts: None, terminal };
    assert!(turborel_cli::run(&mut agent, &given, io));
    agent.terminate().unwrap();
    let (out, err) = (String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap());
    assert!(out.contains("X@TURBOREL>X: ") && out.contains("X@TURBOREL>Y: "), "{out}");
    assert!(err.contains("turborel: notice (SQLSTATE 01H01): careful"), "{err}");
    assert!(!err.contains("01H02") && out.contains("OK, with a warning: SQLSTATE 01H02"), "the last said by the result alone: {err}");
    let timed = err.lines().filter(|l| l.starts_with("Time: ") && l.contains(" ns, server ") && l.contains(", queued ")).count();
    assert_eq!(timed, 2, "{err}");
}
