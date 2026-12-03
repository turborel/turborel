//! \[DESIGN\] `turborel`, the command-line client of the Turborel server
//! (RULES.md D46). It runs SQL given on its command line, read from files
//! or typed, over a connection (`turborel_client`). It runs one statement
//! at a time, each a `<direct SQL statement>` [ISO/IEC 9075:1992 §20.1].
//! It shows a query's rows as a table as they come. It imports files'
//! rows into tables (RULES.md D59). It is a library, `main.rs` its one
//! caller, so tests reach all of it.

pub mod admin;
mod args;
mod command;
pub mod complete;
mod conditional;
pub mod describe;
mod dial;
mod export;
pub mod extension;
pub mod format;
mod help;
mod interrupt;
pub mod line;
mod pager;
pub mod password;
mod prompt;
mod run;
mod show;
mod split;
pub mod timing;
mod vars;
mod words;

use std::net::ToSocketAddrs;

use turborel::error::{Code, SqlError, SqlState};

use turborel_client::agent::Connected;
use turborel_client::connection::{Certificate, Mechanism, Trust};
use turborel_client::scram::Scram;
use turborel_client::target::{Target, connect_offering};
use turborel_client::timeouts::Timeouts;
use turborel_client::tls;
use turborel_client::told::Offer;

/// A failure, as the server reports it.
pub use turborel_client::Failure;

pub use args::{
    Command, Credentials, DEFAULT_HOST, DEFAULT_PORT, Environment, Importing, Input, Options, PASSWORD_VARIABLE, Server, Settings, Tls,
    parse,
};
pub use command::DebugCommand;
pub use dial::Dialer;
pub use interrupt::{Handlers, Interrupts};
pub use run::{Completion, FileSource, Io, Kept, Lines, MORE, Outcome, PROMPT, Screen, Secret, Statements, Terminal, outcome, run};
pub use show::MAX_WIDTH;
pub use split::Splitter;

/// The usage text.
pub const USAGE: &str = "usage: turborel [options]

  -h, --host HOST        the server's host (default localhost)
  -p, --port PORT        its port (default 7422)
      --socket PATH      the server's Unix socket, instead; on Windows, its named
                         pipe, as \\\\.\\pipe\\turborel
      --tls FILE         over TLS, trusting the certificates of the PEM file FILE
      --tls-system-roots over TLS, trusting the platform's certificate authorities
                         too, or instead if --tls is not given
      --server-name NAME the name the server's certificate is checked against
                         (default the host)
      --certificate FILE over TLS, present the certificate chain of the PEM file FILE
      --key FILE         and its private key, of the PEM file FILE
      --tls-least-version VERSION
                         over TLS, take TLS VERSION at least, 1.2 or 1.3
                         (default 1.3)
      --tls-key-exchange GROUPS
                         over TLS, offer the key exchange groups GROUPS, by
                         commas, in order (default X25519MLKEM768, X25519,
                         SECP256R1, SECP384R1)
  -U, --user NAME        who connects (default the user of the environment)
  -d, --database NAME    the database of those the server serves (default its
                         own, or TURBOREL_DATABASE's)
      --role NAME        set the role NAME as the session signs in, as SET ROLE
                         would (default TURBOREL_ROLE's, or the user's own)
  -W, --password         prove it by a password, typed without its echo
  -c, --command SQL      run SQL's statements; more than once for more
  -f, --file FILE        run FILE's statements; more than once for more
      --stop-on-error    end the run at the first statement that fails
      --null TEXT        show a null value as TEXT, and import a field TEXT as
                         null (default nothing)
      --import FILE      insert FILE's rows into the table --table names; more
                         than once for more, in turn with -c and -f
      --table NAME       the table rows are imported into
      --format FORMAT    how FILE is written: csv (default) or tsv
      --header           FILE's first line names the columns of its fields
      --delimiter CHAR   the character between fields (default a comma for csv,
                         a tab for tsv)
      --batch ROWS       commit each ROWS rows imported (default 1000; 0 for all
                         at once)
      --skip-bad-rows    tell a row that fails, and import the rest
      --jobs N           import each FILE over N connections at once, each a
                         range of it (default 1)
      --connect-timeout SECONDS
                         wait at most SECONDS to connect and log in (default 30;
                         0 for no limit)
      --read-timeout SECONDS
                         wait at most SECONDS for each reply of the server
                         (default 0, no limit)
  -v, --set NAME=VALUE   set a variable before the first statement
  -1, --single-transaction
                         run every statement in one transaction, committed if
                         all succeed and rolled back if any fails
  -e, --echo             write each statement before it runs
  -q, --quiet            write no OK after a statement that is not a query
      --safe-updates     refuse an UPDATE or DELETE without WHERE
  -A, --unaligned        rows unaligned, their fields between the separator
  -B, --tab-separated    rows tab-separated, after a line naming the columns,
                         without a footer
      --csv, --html, --json
                         rows as CSV, an HTML table, or JSON objects
      --style STYLE      aligned, unaligned, wrapped, csv, html, json or tabs
      --border N         0, 1 or 2 lines about aligned rows (default 1)
  -F, --separator TEXT   the separator of unaligned rows (default |)
  -t, --tuples-only      the rows alone, without header or footer
  -x, --expanded         each row as a column of NAME | VALUE lines
      --auto-expanded    expanded only when a row is wider than the screen
      --help             print this
      --version          print the release

turborel extension COMMAND manages the packages of extensions in a server's
plug-in directory; turborel extension --help tells its commands. turborel
admin COMMAND administers a server; turborel admin --help tells its commands.
Typed at a terminal, \\? lists the backslash commands, and \\h a statement's
syntax; lines are edited, kept in a history and completed with Tab.
Without -c or -f, statements are read from standard input: typed at a terminal,
each is run once a semicolon ends it, and the end of input (Ctrl-D; Ctrl-Z then
Enter on Windows) quits. The last statement of a file needs no semicolon.
A password may be given in the environment variable TURBOREL_PASSWORD instead;
it is proved by SCRAM-SHA-256, never sent, and only over TLS, a Unix socket or a
named pipe: over plain TCP the client refuses to begin. Without a password, a
certificate presented proves the user its common name names; without either,
the server is asked to trust the user, as one with SERVER.TRUST_LOCAL ON does a
client of its own machine.
An import begins with no transaction active; a row that fails stops it, its
batch rolled back, and says the record and line. Ctrl-C cancels the statement
running. The program exits with 0 if every statement succeeded, 1 if any
statement or row failed, 2 if the connection was lost, and 3 if
STOP_ON_ERROR ended a script at a statement that failed.";

/// How the end of typed input is given, Ctrl-D, or on Windows Ctrl-Z then
/// Enter.
#[cfg(not(windows))]
const END_OF_INPUT: &str = "Ctrl-D";
#[cfg(windows)]
const END_OF_INPUT: &str = "Ctrl-Z then Enter";

/// What the program prints as a typed session begins (RULES.md D46). It
/// names the client and its licence, the server `connection` reached as
/// `options` say, as whom, and how to end.
pub fn banner(options: &Options, connection: &Connected) -> String {
    let at = match &options.server {
        Server::Tcp { host, port, tls: Some(_) } => format!("at {host}:{port} over TLS"),
        Server::Tcp { host, port, tls: None } => format!("at {host}:{port}"),
        #[cfg(any(unix, windows))]
        Server::Socket(path) => format!("at the socket {}", path.display()),
    };
    format!(
        "{}, the command-line client\nCopyright 2026, Turborel Inc.\nDistributed under the BSD-2-Clause Plus Patent License.\n\n\
         Connected to {} {at}, as {}.\nEnd each statement with a semicolon; end of input ({END_OF_INPUT}) quits.\n",
        turborel::product(),
        connection.server(),
        connection.authorization(),
    )
}

/// Connects as `options` say, a password typed read by `typed`.
///
/// # Errors
///
/// Why it cannot, as the server cannot be reached, or refuses the user.
pub fn connect(options: &Options, typed: impl FnOnce() -> std::io::Result<String>) -> Result<Connected, String> {
    in_the_clear(options)?;
    let mut mechanism = mechanism(&options.credentials, typed)?;
    let offer = offer(options.database.as_deref(), options.role.as_deref());
    reach(&options.server, (&options.user, mechanism.as_mut()), (options.timeouts, offer)).map_err(|unreached| match unreached {
        Unreached::Address(why) => why,
        Unreached::Refused(failure) => failure.to_string(),
    })
}

/// \[DESIGN\] A password is proved only over TLS, a Unix socket or a named
/// pipe (RULES.md D43). So one to be proved over plain TCP is refused
/// before it is asked for, with SQLSTATE 28000 as the server refuses it.
/// The refusal names the options that reach the server so.
fn in_the_clear(options: &Options) -> Result<(), String> {
    let password = matches!(options.credentials, Credentials::Ask | Credentials::Given(_));
    if !password || !matches!(options.server, Server::Tcp { tls: None, .. }) {
        return Ok(());
    }
    let msg = "[DESIGN] a password is proved only over TLS, a Unix socket or a named pipe, never over plain TCP. Connect with --tls FILE \
               or --tls-system-roots, or with --socket PATH to the socket the server's SERVER.SOCKET names";
    Err(Failure::from(&SqlError::new(Code::Connection, msg).with_state(SqlState::INVALID_AUTHORIZATION)).to_string())
}

/// How `credentials` are proved, a password typed read by `typed`.
fn mechanism(credentials: &Credentials, typed: impl FnOnce() -> std::io::Result<String>) -> Result<Box<dyn Mechanism>, String> {
    Ok(match credentials {
        Credentials::Trust => Box::new(Trust),
        Credentials::Ask => Box::new(Scram::new(&typed().map_err(|e| format!("cannot read the password: {e}"))?)),
        Credentials::Given(password) => Box::new(Scram::new(&password.0)),
        Credentials::Certificate => Box::new(Certificate),
    })
}

/// Why a server was not reached.
enum Unreached {
    /// Where it is cannot be found.
    Address(String),
    /// It cannot be connected to, or refuses.
    Refused(Failure),
}

/// What a connection asks for as it opens. It names `database`, of those
/// the server serves, and `role`, which its session sets as it signs in,
/// each if given (RULES.md D1550, D2605).
fn offer(database: Option<&str>, role: Option<&str>) -> Offer {
    Offer { database: database.map(str::to_owned), role: role.map(str::to_owned), ..Offer::default() }
}

/// Connects to `server` as `user`, proved by `mechanism`, waiting on it as
/// `timeouts` say, asking what `offer` asks, its database and its role
/// (RULES.md D1550, D2605). Each of its addresses is tried in turn, until one is
/// connected to or refuses. If none is reached, the failure says why of
/// each. So one address's, as a TLS handshake failed, is not hidden by
/// another's, as one nothing listens at.
fn reach(
    server: &Server,
    (user, mechanism): (&str, &mut dyn Mechanism),
    (timeouts, offer): (Timeouts, Offer),
) -> Result<Connected, Unreached> {
    let mut failures: Vec<(String, Failure)> = Vec::new();
    for target in targets(server).map_err(Unreached::Address)? {
        match connect_offering(&target, (user, mechanism), (timeouts, offer.clone())) {
            Ok(connection) => return Ok(connection),
            Err(failure) => {
                // A refusal is the server's answer, so no other address is tried.
                if failure.sqlstate != SqlState::CONNECTION_FAILURE.as_str() {
                    return Err(Unreached::Refused(failure));
                }
                failures.push((address_of(&target), failure));
            }
        }
    }
    let Some((_, first)) = failures.first() else { return Err(Unreached::Address("the host has no address".to_owned())) };
    if failures.len() == 1 {
        return Err(Unreached::Refused(first.clone()));
    }
    let each: Vec<String> = failures.iter().map(|(at, f)| format!("at {at}: {}", f.message)).collect();
    Err(Unreached::Refused(Failure { message: each.join("; "), ..first.clone() }))
}

/// The address `target` reaches, as shown.
fn address_of(target: &Target) -> String {
    match target {
        Target::Tcp(address) => address.to_string(),
        #[cfg(any(unix, windows))]
        Target::Local(path) => path.display().to_string(),
        Target::Tls(address, ..) => address.to_string(),
    }
}

/// Each way to reach `server`, in the order tried.
fn targets(server: &Server) -> Result<Vec<Target>, String> {
    match server {
        Server::Tcp { host, port, tls } => {
            let addresses = (host.as_str(), *port).to_socket_addrs().map_err(|e| format!("cannot find {host}: {e}"))?;
            let Some(secured) = tls else { return Ok(addresses.map(Target::Tcp).collect()) };
            let store = tls::roots(secured.roots.as_deref(), secured.system).map_err(|e| e.to_string())?;
            let config = match &secured.identity {
                Some((chain, key)) => tls::presenting_offering(store, (chain, key), &secured.offer),
                None => tls::offering(store, &secured.offer),
            }
            .map_err(|e| e.to_string())?;
            let name = secured.name.clone().unwrap_or_else(|| host.clone());
            Ok(addresses.map(|address| Target::Tls(address, name.clone(), config.clone())).collect())
        }
        #[cfg(any(unix, windows))]
        Server::Socket(path) => Ok(vec![Target::Local(path.clone())]),
    }
}
