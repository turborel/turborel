//! Imports (RULES.md D59). The rows of files `--import` names are inserted
//! into a table, in turn with the statements named. What each did is said,
//! and its failures told.

use std::cell::Cell;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::rc::Rc;

use turborel::db::Database;
use turborel_cli::{Credentials, Dialer, Importing, Input, Io, Server, Terminal, Tls};
use turborel_client::agent::Agent;
use turborel_client::import::{Dialect, Import};
use turborel_client::settings::TlsOffer;

use crate::common::{Closed, Running, Scratch, command, options, pki, ran, start};
use crate::sessions::with_passwords;

/// A server of a database where X has table T, of a key K and a string S.
fn served() -> (Database, Running) {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K INTEGER PRIMARY KEY, S VARCHAR(5))").unwrap();
    let server = start(&db, &[]);
    (db, server)
}

/// The file `name` of `scratch`, holding `text`.
fn file(scratch: &Scratch, name: &str, text: &str) -> PathBuf {
    let path = scratch.path(name);
    std::fs::write(&path, text).unwrap();
    path
}

/// An import into T, as CSV with a header, stopping at a bad row unless
/// `skip`.
fn into_t(skip: bool) -> Importing {
    Importing { into: Import { skip, ..Import::into("T") }, dialect: Dialect::csv().with_header(), jobs: 1 }
}

/// Verifies: [DESIGN] RULES.md D59. A file's rows are imported in turn
/// with the statements named, what it imported said. One with rows
/// skipped tells each, says how many, and fails the run.
#[test]
fn files_are_imported_in_turn() {
    let (_db, server) = served();
    let scratch = Scratch::new("cli-import-turn");
    let good = file(&scratch, "good.csv", "K,S\n1,a\n2,\"b,c\"\n");
    let bad = file(&scratch, "bad.csv", "K,S\n3,d\nx,e\n4,toolong\n");
    let mut given = options(&server, vec![Input::Import(good), command("SELECT COUNT(*) FROM T")]);
    given.import = Some(into_t(false));
    let run = ran(&given, "", false);
    assert!(run.succeeded, "{}", run.err);
    assert!(run.out.starts_with("OK, 2 rows imported\n") && run.out.ends_with(" 2\n(1 row)\n"), "{}", run.out);
    let mut skipping = options(&server, vec![Input::Import(bad.clone())]);
    skipping.import = Some(into_t(true));
    let run = ran(&skipping, "", false);
    assert!(!run.succeeded, "a row skipped fails the run");
    assert_eq!(run.out, "OK, 1 row imported, 2 skipped\n");
    let told: Vec<&str> = run.err.lines().collect();
    let shown = bad.display();
    assert_eq!(told.len(), 2, "{}", run.err);
    assert!(told[0].starts_with(&format!("turborel: {shown}: record 2, line 3: SQLCODE -301 (SQLSTATE 22018): ")), "{}", told[0]);
    assert!(told[1].starts_with(&format!("turborel: {shown}: record 3, line 4: SQLCODE -301 (SQLSTATE 22001): ")), "{}", told[1]);
    assert!(told[1].ends_with("; skipped"), "{}", told[1]);
}

/// Verifies: [DESIGN] RULES.md D59, D46. An import that fails is told, its
/// record and line, what was committed and rolled back, and the run goes
/// on, or with `--stop-on-error` ends there. A file that cannot be read
/// ends it. An import named with no table to import into is refused.
#[test]
fn an_import_that_fails_is_told() {
    let (_db, server) = served();
    let scratch = Scratch::new("cli-import-fails");
    let bad = file(&scratch, "bad.csv", "K,S\n1,a\n1,b\n");
    let mut given = options(&server, vec![Input::Import(bad.clone()), command("SELECT COUNT(*) FROM T")]);
    given.import = Some(into_t(false));
    let run = ran(&given, "", false);
    assert!(!run.succeeded);
    let said = format!("turborel: {}: record 2, line 3: SQLCODE ", bad.display());
    assert!(run.err.starts_with(&said), "{}", run.err);
    assert!(run.err.ends_with("; 0 rows committed, 1 rolled back\n"), "{}", run.err);
    assert!(run.out.ends_with(" 0\n(1 row)\n"), "the run goes on: {}", run.out);
    given.stop_on_error = true;
    let run = ran(&given, "", false);
    assert_eq!(run.out, "", "the run ends there");
    let missing = scratch.path("missing.csv");
    let mut unread = options(&server, vec![Input::Import(missing.clone()), command("SELECT 1")]);
    unread.import = Some(into_t(false));
    let run = ran(&unread, "", false);
    assert!(run.err.starts_with(&format!("turborel: cannot read {}: ", missing.display())), "{}", run.err);
    assert_eq!(run.out, "");
    let tableless = ran(&options(&server, vec![Input::Import(missing)]), "", false);
    assert_eq!(tableless.err, "turborel: [DESIGN] --import needs --table\n");
}

/// Verifies: [DESIGN] RULES.md D59, D46. A run over a connection of its
/// own imports as an SQL-agent's does, and what it says that cannot be
/// written ends the run. An SQL-agent with no current connection imports
/// nothing, saying so [ISO/IEC 9075:1992 §15.3 GR9].
#[test]
fn an_import_needs_a_connection_and_its_output() {
    let (_db, server) = served();
    let scratch = Scratch::new("cli-import-connection");
    let rows = file(&scratch, "rows.csv", "K\n1\n");
    let mut given = options(&server, vec![Input::Import(rows.clone()), command("SELECT 1")]);
    given.import = Some(into_t(false));
    let mut connection = turborel_cli::connect(&given, || Ok(String::new())).unwrap();
    let mut err = Vec::new();
    let io =
        Io { input: &mut std::io::empty(), typed: false, out: &mut Closed, err: &mut err, interrupts: None, terminal: Terminal::default() };
    assert!(!turborel_cli::run(&mut connection, &given, io));
    assert_eq!(String::from_utf8(err).unwrap(), "turborel: cannot write: closed\n", "the run ends there");
    connection.terminate().unwrap();
    let mut gone = options(&server, vec![command("DISCONNECT CURRENT"), Input::Import(rows.clone())]);
    gone.import = Some(into_t(false));
    let run = ran(&gone, "", false);
    let said = format!("turborel: {}: SQLCODE -919 (SQLSTATE 08003): ", rows.display());
    assert!(run.err.starts_with(&said), "{}", run.err);
    assert!(run.err.ends_with("; 0 rows committed, 0 rolled back\n"), "{}", run.err);
}

/// Verifies: [EXTENSION] RULES.md D59, D181, D184. UUIDs imported from
/// CSV in their braced, upper-case and bare forms are stored, and shown
/// in a column as wide as their text, hyphenated in lower case. A field
/// that is no UUID's is skipped with 22018.
#[test]
fn uuids_are_imported_and_shown() {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION X CREATE TABLE T (K UUID PRIMARY KEY, S VARCHAR(5))").unwrap();
    let server = start(&db, &[]);
    let scratch = Scratch::new("cli-import-uuids");
    let text = "K,S\n{919108F7-52D1-4320-9BAC-F847DB4148A8},a\n0f0e0d0c0b0a49088706050403020100,b\nnot-a-uuid,c\n";
    let csv = file(&scratch, "ids.csv", text);
    let mut given = options(&server, vec![Input::Import(csv), command("SELECT K, S FROM T ORDER BY K")]);
    given.import = Some(into_t(true));
    let run = ran(&given, "", false);
    assert!(run.err.contains("record 3, line 4: SQLCODE -301 (SQLSTATE 22018): "), "{}", run.err);
    let shown = " K                                    | S\n\
                 --------------------------------------+-------\n \
                 0f0e0d0c-0b0a-4908-8706-050403020100 | b\n \
                 919108f7-52d1-4320-9bac-f847db4148a8 | a\n\
                 (2 rows)\n";
    assert_eq!(run.out, format!("OK, 2 rows imported, 1 skipped\n{shown}"));
}

/// Verifies: [DESIGN] RULES.md D1148. With `--jobs`, a file is imported
/// over that many connections at once, the rows said those of every job,
/// each row once. A bad row in a later range is told by its record and
/// line in the whole file. A quoted line break where the file is split,
/// and standard input, are refused before any row, saying to use one job.
#[test]
fn a_file_is_imported_by_jobs() {
    let (_db, server) = served();
    let scratch = Scratch::new("cli-import-jobs");
    let text = (1..=900_u32).fold("K,S\n".to_owned(), |mut text, k| {
        writeln!(text, "{k},s{}", k % 7).unwrap();
        text
    });
    let rows = file(&scratch, "rows.csv", &text);
    let mut given = options(&server, vec![Input::Import(rows), command("SELECT COUNT(*), SUM(K) FROM T")]);
    given.import = Some(Importing { jobs: 4, ..into_t(false) });
    let run = ran(&given, "", false);
    assert!(run.succeeded, "{}", run.err);
    assert!(run.out.starts_with("OK, 900 rows imported\n"), "{}", run.out);
    assert!(run.out.contains("405450"), "each row once: {}", run.out);
    let bad = text.replace("\n850,s3\n", "\n850,toolong\n");
    let emptied = [command("DELETE FROM T"), command("COMMIT"), Input::Import(file(&scratch, "bad.csv", &bad))];
    let mut failing = options(&server, emptied.to_vec());
    failing.import = Some(Importing { into: Import { batch: 0, ..Import::into("T") }, jobs: 3, ..into_t(false) });
    let run = ran(&failing, "", false);
    assert!(!run.succeeded);
    assert!(run.err.contains(": record 850, line 851: SQLCODE -301 (SQLSTATE 22001)"), "{}", run.err);
    let quoted: String = format!("K,S\n1,\"{}\"\n2,b\n", "a\n".repeat(400));
    let mut straddling = options(&server, vec![Input::Import(file(&scratch, "quoted.csv", &quoted))]);
    straddling.import = Some(Importing { jobs: 2, ..into_t(false) });
    let run = ran(&straddling, "", false);
    assert!(run.err.contains("import it with --jobs 1"), "{}", run.err);
    let mut standard = options(&server, vec![Input::Import(PathBuf::from("/dev/stdin"))]);
    standard.import = Some(Importing { jobs: 2, ..into_t(false) });
    let run = ran(&standard, "", false);
    assert!(run.err.contains("standard input") || run.err.contains("cannot read"), "{}", run.err);
}

/// Verifies: [DESIGN] RULES.md D1148. An import over several connections,
/// its user proved by a password typed, proves each job by that password,
/// not asking for it again.
#[test]
fn a_password_typed_proves_each_job() {
    let pki = pki("cli-import-typed");
    let (db, server) = with_passwords(&pki);
    db.schema("CREATE SCHEMA AUTHORIZATION ANN CREATE TABLE T (K INTEGER PRIMARY KEY, S VARCHAR(5))").unwrap();
    let text = (1..=600_u32).fold("K,S\n".to_owned(), |mut text, k| {
        writeln!(text, "{k},s").unwrap();
        text
    });
    let rows = file(&pki.scratch, "rows.csv", &text);
    let mut given = options(&server, vec![Input::Import(rows), command("SELECT COUNT(*) FROM T")]);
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
    given.import = Some(Importing { jobs: 3, ..into_t(false) });
    let connection = turborel_cli::connect(&given, || Ok("ann's".into())).unwrap();
    let asked = Rc::new(Cell::new(0_u32));
    let counted = Rc::clone(&asked);
    let ask = Box::new(move || {
        counted.set(counted.get().saturating_add(1));
        Err(std::io::Error::other("asked again"))
    });
    let mut agent = Agent::connected(Dialer::new(given.clone(), ask).with_typed(Some("ann's".into())), connection);
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let io =
        Io { input: &mut std::io::empty(), typed: false, out: &mut out, err: &mut err, interrupts: None, terminal: Terminal::default() };
    let succeeded = turborel_cli::run(&mut agent, &given, io);
    agent.terminate().unwrap();
    assert!(succeeded, "{}", String::from_utf8_lossy(&err));
    assert!(String::from_utf8(out).unwrap().starts_with("OK, 600 rows imported\n"));
    assert_eq!(asked.get(), 0, "not asked again");
}
