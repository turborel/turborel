//! The command line, which says where the server is, who connects and what
//! is run.

use std::path::PathBuf;

use std::time::Duration;

use turborel_cli::{Command, Credentials, DEFAULT_HOST, DEFAULT_PORT, Importing, Input, Options, PASSWORD_VARIABLE, Server, Tls, parse};
use turborel_client::import::{Dialect, Import};
use turborel_client::settings::{ChannelBinding, Group, LeastVersion, TlsMode, TlsOffer};
use turborel_client::timeouts::{CONNECT_WITHIN, Timeouts};

/// The options of `line`, in an environment of `vars`.
fn parsed(line: &[&str], vars: &[(&str, &str)]) -> Result<Options, String> {
    let args: Vec<String> = line.iter().map(|&a| a.to_owned()).collect();
    let env = |name: &str| vars.iter().find(|(n, _)| *n == name).map(|(_, v)| (*v).to_owned());
    parse(&args, &env).map(|command| match command {
        Command::Run(options) => *options,
        Command::Help
        | Command::Version
        | Command::Extension(_)
        | Command::ExtensionHelp
        | Command::Admin(_)
        | Command::AdminHelp
        | Command::Range(_)
        | Command::RangeHelp => {
            panic!("help")
        }
    })
}

/// Verifies: [DESIGN] RULES.md D46, D3211. With nothing named, the client
/// reaches localhost at port 7422 over TLS of `verify-full`, as the user
/// of the environment, trusted, and reads standard input. A null is shown
/// as nothing. It waits 30 seconds to connect and log in, and for replies
/// without limit.
#[test]
fn defaults_reach_the_local_server() {
    let options = parsed(&[], &[("USER", "ann")]).unwrap();
    let verified = Some(Tls { mode: TlsMode::VerifyFull, ..Tls::default() });
    assert_eq!(options.server, Server::Tcp { host: DEFAULT_HOST.into(), port: DEFAULT_PORT, tls: verified });
    assert_eq!(DEFAULT_PORT, 7422);
    assert_eq!((options.user.as_str(), options.inputs.as_slice(), options.null.as_str()), ("ann", [Input::Standard].as_slice(), ""));
    assert!(matches!(options.credentials, Credentials::Trust));
    assert!(!options.stop_on_error);
    assert_eq!(options.timeouts, Timeouts { connect: Some(CONNECT_WITHIN), read: None });
    assert_eq!(CONNECT_WITHIN, Duration::from_secs(30));
    assert_eq!(parsed(&[], &[("USERNAME", "bob")]).unwrap().user, "bob", "as Windows names it");
    assert_eq!(parsed(&[], &[]).unwrap_err(), "name the user: --user NAME");
}

/// Verifies: [DESIGN] RULES.md D46. Every option is taken, its short form
/// too. Statements run in the order named. A password is typed if asked
/// for, else taken from TURBOREL_PASSWORD if it is set.
#[test]
fn options_are_taken() {
    let line = [
        "-h",
        "db.example",
        "-p",
        "7000",
        "-U",
        "carol",
        "--tls",
        "ca.pem",
        "--server-name",
        "db",
        "-c",
        "SELECT 1",
        "-f",
        "a.sql",
        "--command",
        "SELECT 2",
        "--stop-on-error",
        "--null",
        "<null>",
        "--connect-timeout",
        "0",
        "--read-timeout",
        "5",
    ];
    let options = parsed(&line, &[(PASSWORD_VARIABLE, "secret")]).unwrap();
    let tls = Some(Tls { roots: Some(PathBuf::from("ca.pem")), name: Some("db".into()), ..Tls::default() });
    assert_eq!(options.server, Server::Tcp { host: "db.example".into(), port: 7000, tls });
    let inputs = [Input::Command("SELECT 1".into()), Input::File(PathBuf::from("a.sql")), Input::Command("SELECT 2".into())];
    assert_eq!((options.user.as_str(), options.inputs.as_slice(), options.null.as_str()), ("carol", inputs.as_slice(), "<null>"));
    assert!(options.stop_on_error);
    assert_eq!(options.timeouts, Timeouts { connect: None, read: Some(Duration::from_secs(5)) }, "0 for no limit");
    let Credentials::Given(password) = &options.credentials else { panic!("given") };
    assert_eq!(password.0, "secret");
    assert_eq!(format!("{:?}", options.credentials), "Given(Password(..))", "never shown");
    let long =
        parsed(&["--host", "h", "--port", "1", "--user", "u", "--password", "--file", "b.sql"], &[(PASSWORD_VARIABLE, "x")]).unwrap();
    assert!(matches!(long.credentials, Credentials::Ask), "typed, if asked for");
    assert_eq!(long.inputs, [Input::File(PathBuf::from("b.sql"))]);
}

/// Verifies: [DESIGN] RULES.md D43, D46. `--certificate` and `--key` name
/// the certificate the client presents over TLS, and its key. Without a
/// password, the certificate proves the user. With one, the password does,
/// the certificate presented still.
#[test]
fn a_certificate_is_presented() {
    let line = ["--tls", "ca.pem", "--certificate", "c.pem", "--key", "k.pem"];
    let options = parsed(&line, &[("USER", "u")]).unwrap();
    let identity = Some((PathBuf::from("c.pem"), PathBuf::from("k.pem")));
    let tls = Some(Tls { roots: Some(PathBuf::from("ca.pem")), identity: identity.clone(), ..Tls::default() });
    assert_eq!(options.server, Server::Tcp { host: DEFAULT_HOST.into(), port: DEFAULT_PORT, tls });
    assert!(matches!(options.credentials, Credentials::Certificate));
    let with_password = parsed(&line, &[("USER", "u"), (PASSWORD_VARIABLE, "x")]).unwrap();
    assert!(matches!(with_password.credentials, Credentials::Given(_)));
}

/// Verifies: [DESIGN] RULES.md D46. `--help` asks for the usage. A command
/// line that is wrong is refused, saying why.
#[test]
fn a_wrong_command_line_is_refused() {
    let help = parse(&["-c".into(), "x".into(), "--help".into()], &|_| None).unwrap();
    assert!(matches!(help, Command::Help));
    let wrong = |line: &[&str]| parsed(line, &[("USER", "u")]).unwrap_err();
    assert!(wrong(&["--verbose"]).starts_with("--verbose is not an option\n\nusage: turborel"));
    assert_eq!(wrong(&["-c"]), "-c needs a value");
    assert_eq!(wrong(&["-p", "70000"]), "70000 is no port");
    assert_eq!(wrong(&["--read-timeout", "soon"]), "soon is no number of seconds");
    assert_eq!(wrong(&["--connect-timeout", "-1"]), "-1 is no number of seconds");
    let of_tls = "--tls, --tls-system-roots, --server-name, --certificate, --key, --tls-least-version, --tls-key-exchange and \
                  --channel-binding are of TLS, which the mode disable leaves out";
    let disabled = |more: &[&str]| wrong(&[&["--tls-mode", "disable"][..], more].concat());
    assert_eq!(disabled(&["--server-name", "db"]), of_tls);
    assert_eq!(disabled(&["--certificate", "c.pem", "--key", "k.pem"]), of_tls);
    assert_eq!((disabled(&["--tls-least-version", "1.2"]), disabled(&["--tls-key-exchange", "MLKEM1024"])), (of_tls.into(), of_tls.into()));
    assert_eq!((disabled(&["--tls", "ca.pem"]), disabled(&["--channel-binding", "require"])), (of_tls.into(), of_tls.into()));
    assert_eq!(wrong(&["--tls-mode", "none"]), "--tls-mode is none, not one of disable, prefer, require, verify-ca, verify-full");
    assert_eq!(wrong(&["--channel-binding", "always"]), "--channel-binding is always, not one of disable, prefer, require");
    let both = "--certificate and --key name a certificate and its key: both";
    assert_eq!(
        (wrong(&["--tls", "ca.pem", "--certificate", "c.pem"]), wrong(&["--tls", "ca.pem", "--key", "k.pem"])),
        (both.into(), both.into())
    );
    let elsewhere = "--socket names where the server is: not with --host, --port or TLS";
    for other in [["--host", "h"], ["--port", "1"], ["--tls", "ca.pem"], ["--tls-mode", "disable"]] {
        let line = [&["--socket", "s"][..], &other[..]].concat();
        let said = wrong(&line);
        assert!(said == elsewhere || said.ends_with("Windows only"), "{said}");
    }
    let said = wrong(&["--socket", "s", "--tls-system-roots"]);
    assert!(said == elsewhere || said.ends_with("Unix only"), "{said}");
}

/// Verifies: [DESIGN] RULES.md D2758, D46. Over TLS the client takes TLS
/// 1.3 alone and offers rustls's groups unless told. `--tls-least-version
/// 1.2` takes TLS 1.2 too, and `--tls-key-exchange` names the groups
/// offered, in any case, in order. A version of neither, or a list of no
/// group, of an unknown one or of one twice, is refused, saying why.
#[test]
fn the_tls_offered_is_named_by_options() {
    let offer = |line: &[&str]| match parsed(line, &[("USER", "u")]).map(|o| o.server) {
        Ok(Server::Tcp { tls, .. }) => Ok(tls.unwrap().offer),
        #[cfg(any(unix, windows))]
        Ok(Server::Socket(_)) => panic!("TCP"),
        Err(e) => Err(e),
    };
    assert_eq!(offer(&["--tls", "ca.pem"]), Ok(TlsOffer::default()));
    assert_eq!(offer(&["--tls-least-version", "1.2"]).map(|o| o.least_version), Ok(LeastVersion::Tls12), "of the default mode");
    let named = offer(&["--tls", "ca.pem", "--tls-least-version", "1.2", "--tls-key-exchange", "mlkem1024,X25519"]).unwrap();
    assert_eq!((named.least_version, named.key_exchange), (LeastVersion::Tls12, vec![Group::Mlkem1024, Group::X25519]));
    assert_eq!(offer(&["--tls", "ca.pem", "--tls-least-version", "1.1"]), Err("1.1 is no version of TLS: 1.2 or 1.3".into()));
    for wrong in ["", "X448", "X25519,X25519"] {
        assert!(offer(&["--tls", "ca.pem", "--tls-key-exchange", wrong]).is_err(), "{wrong:?}");
    }
}

/// Verifies: [DESIGN] RULES.md D26, D46. `--tls-system-roots` asks for
/// TLS trusting the platform's certificate authorities, beside the file
/// `--tls` names, or alone. Without it, only the file's are trusted.
#[test]
fn the_platforms_authorities_are_trusted_when_asked() {
    let tls = |line: &[&str]| match parsed(line, &[("USER", "u")]).unwrap().server {
        Server::Tcp { tls, .. } => tls,
        #[cfg(any(unix, windows))]
        Server::Socket(_) => panic!("TCP"),
    };
    let alone = Tls { system: true, name: Some("db".into()), ..Tls::default() };
    assert_eq!(tls(&["--tls-system-roots", "--server-name", "db"]), Some(alone));
    let both = Tls { roots: Some(PathBuf::from("ca.pem")), system: true, ..Tls::default() };
    assert_eq!(tls(&["--tls", "ca.pem", "--tls-system-roots"]), Some(both));
    assert_eq!(tls(&["--tls", "ca.pem"]).map(|t| t.system), Some(false), "only when asked");
    assert_eq!(tls(&[]), Some(Tls::default()), "verify-full, trusting none until named");
}

/// Verifies: [DESIGN] RULES.md D3211, D3214. `--tls-mode` names how TLS is
/// used over TCP, each mode taken, `disable` as plain TCP, and else
/// TURBOREL_TLS_MODE does, the option first. `verify-full` is the mode
/// otherwise. `--tls` names the authorities trusted, and else
/// TURBOREL_TLS_ROOTS does. An empty variable names nothing.
#[test]
fn the_tls_mode_is_verify_full_unless_named() {
    let tls = |line: &[&str], vars: &[(&str, &str)]| {
        let vars = [&[("USER", "u")][..], vars].concat();
        match parsed(line, &vars).unwrap().server {
            Server::Tcp { tls, .. } => tls,
            #[cfg(any(unix, windows))]
            Server::Socket(_) => panic!("TCP"),
        }
    };
    assert_eq!(tls(&[], &[]).map(|t| t.mode), Some(TlsMode::VerifyFull));
    for (word, mode) in [("prefer", TlsMode::Prefer), ("require", TlsMode::Require), ("verify-ca", TlsMode::VerifyCa)] {
        assert_eq!(tls(&["--tls-mode", word], &[]).map(|t| t.mode), Some(mode), "{word}");
        assert_eq!(tls(&[], &[("TURBOREL_TLS_MODE", word)]).map(|t| t.mode), Some(mode), "{word} of the environment");
    }
    assert_eq!(tls(&["--tls-mode", "disable"], &[]), None, "plain TCP");
    assert_eq!(tls(&[], &[("TURBOREL_TLS_MODE", "disable")]), None);
    assert_eq!(tls(&["--tls-mode", "require"], &[("TURBOREL_TLS_MODE", "disable")]).map(|t| t.mode), Some(TlsMode::Require));
    assert_eq!(tls(&[], &[("TURBOREL_TLS_MODE", "")]).map(|t| t.mode), Some(TlsMode::VerifyFull), "empty, so none named");
    let rooted = tls(&[], &[("TURBOREL_TLS_ROOTS", "ca.pem")]).unwrap();
    assert_eq!(rooted.roots, Some(PathBuf::from("ca.pem")));
    assert_eq!(tls(&["--tls", "mine.pem"], &[("TURBOREL_TLS_ROOTS", "ca.pem")]).unwrap().roots, Some(PathBuf::from("mine.pem")));
    assert_eq!(tls(&[], &[("TURBOREL_TLS_ROOTS", "")]).unwrap().roots, None);
}

/// Verifies: [DESIGN] RULES.md D3212. A password's SCRAM requires a
/// channel binding over TLS whose mode verifies the server's certificate,
/// and prefers one over TLS that does not, or with none. `--channel-binding`
/// names it otherwise, whatever the mode.
#[test]
fn channel_binding_is_required_over_verified_tls_unless_named() {
    let binding = |line: &[&str]| parsed(line, &[("USER", "u")]).unwrap().server.channel_binding();
    assert_eq!(binding(&[]), ChannelBinding::Require);
    assert_eq!(binding(&["--tls-mode", "verify-ca"]), ChannelBinding::Require);
    assert_eq!(binding(&["--tls-mode", "require"]), ChannelBinding::Prefer, "unverified");
    assert_eq!(binding(&["--tls-mode", "prefer"]), ChannelBinding::Prefer);
    assert_eq!(binding(&["--tls-mode", "disable"]), ChannelBinding::Prefer, "no TLS");
    assert_eq!(binding(&["--channel-binding", "prefer"]), ChannelBinding::Prefer);
    assert_eq!(binding(&["--channel-binding", "disable"]), ChannelBinding::Disable);
    assert_eq!(binding(&["--tls-mode", "require", "--channel-binding", "require"]), ChannelBinding::Require);
}

/// Verifies: [DESIGN] RULES.md D42, D46. `--socket` reaches the server at a
/// Unix socket, on Unix, and at a named pipe, on Windows. Elsewhere it is
/// refused, saying why.
#[test]
fn a_socket_is_reached_on_unix_and_a_pipe_on_windows() {
    let local = if cfg!(windows) { r"\\.\pipe\turborel" } else { "/run/turborel.sock" };
    let reached = parsed(&["--socket", local], &[("USER", "u")]);
    #[cfg(any(unix, windows))]
    assert_eq!(reached.unwrap().server, Server::Socket(PathBuf::from(local)));
    #[cfg(not(any(unix, windows)))]
    assert_eq!(reached.unwrap_err(), "--socket: a Unix socket is reached on Unix only, a named pipe on Windows only");
}

/// Verifies: [DESIGN] RULES.md D59. `--import` names a file whose rows are
/// imported, in turn with the statements named, into the table `--table`
/// names, as CSV unless `--format` says tab-separated, any case, with the
/// header, delimiter, batch, skipping and jobs named (RULES.md D1148). A
/// null is written as `--null` says. By default it is CSV, no header, 1000
/// rows a batch, stopping at a bad row, and one job.
#[test]
fn imports_are_named() {
    let line = ["-c", "SELECT 1", "--import", "a.tsv", "--table", "X.T", "--format", "TSV", "--header", "--delimiter", ";"];
    let more = ["--batch", "5", "--skip-bad-rows", "--null", "NULL", "--import", "b.tsv", "--jobs", "4"];
    let options = parsed(&[&line[..], &more[..]].concat(), &[("USER", "u")]).unwrap();
    let inputs = [Input::Command("SELECT 1".into()), Input::Import(PathBuf::from("a.tsv")), Input::Import(PathBuf::from("b.tsv"))];
    assert_eq!(options.inputs, inputs);
    let dialect = Dialect::tsv().with_delimiter(';').unwrap().with_header().with_null("NULL");
    let into = Import { table: "X.T".into(), batch: 5, skip: true };
    assert_eq!(options.import, Some(Importing { into, dialect, jobs: 4 }));
    let plain = parsed(&["--import", "a.csv", "--table", "T", "--format", "csv"], &[("USER", "u")]).unwrap();
    assert_eq!(plain.import, Some(Importing { into: Import::into("T"), dialect: Dialect::csv().with_null(""), jobs: 1 }));
    assert_eq!(Import::into("T").batch, 1000);
    assert_eq!(parsed(&[], &[("USER", "u")]).unwrap().import, None);
}

/// Verifies: [DESIGN] RULES.md D59. An import's command line that is wrong
/// is refused, saying why. It may name no table, or an import's options
/// without one. It may name a format not known, a delimiter not one
/// character, or a quote. It may name a batch not a number, or jobs not a
/// number above 0 (RULES.md D1148).
#[test]
fn a_wrong_import_is_refused() {
    let wrong = |line: &[&str]| parsed(line, &[("USER", "u")]).unwrap_err();
    assert_eq!(wrong(&["--import", "a.csv"]), "--import needs the table its rows go into: --table NAME");
    let without = "--table, --format, --header, --delimiter, --batch, --skip-bad-rows and --jobs are of an import: name --import FILE too";
    let alones = [
        &["--table", "T"][..],
        &["--format", "csv"],
        &["--header"],
        &["--delimiter", ";"],
        &["--batch", "1"],
        &["--skip-bad-rows"],
        &["--jobs", "2"],
    ];
    for alone in alones {
        assert_eq!(wrong(alone), without, "{alone:?}");
    }
    let import = ["--import", "a.csv", "--table", "T"];
    let with = |more: &[&str]| wrong(&[&import[..], more].concat());
    assert_eq!(with(&["--format", "json"]), "json is no format: csv or tsv");
    assert_eq!(with(&["--delimiter", ";;"]), "--delimiter is one character, not \";;\"");
    assert_eq!(with(&["--delimiter", ""]), "--delimiter is one character, not \"\"");
    assert!(with(&["--delimiter", "\""]).starts_with("[DESIGN] a delimiter is one ASCII character"));
    assert_eq!(with(&["--batch", "many"]), "many is no number of rows");
    assert_eq!(with(&["--jobs", "0"]), "0 is no number of jobs: 1 or more");
    assert_eq!(with(&["--jobs", "x"]), "x is no number of jobs: 1 or more");
}
