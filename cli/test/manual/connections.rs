//! The examples of CONNECT, SET CONNECTION and DISCONNECT, run as printed.
//! The client is ANN's at one server, and BOB is a user of another, which
//! the pages name at port 7492. The port the test's server has stands for
//! it, and the operating system's text of a refused connection for the one
//! printed, which differs from one system to another, as does the address
//! it was refused at. The places of errors are marked, as the port that
//! stands for 7492 may be longer.

use turborel::db::Database;

use super::{Client, Example, examples};
use crate::common::{Running, start};

/// The second server's address as the pages write it.
const PRINTED_AT: &str = "localhost:7492";
/// What the place of an error in its statement begins with.
const PLACE: &str = "(at character ";
/// What a refused connection's failure begins with.
const CANNOT: &str = "cannot connect: ";
/// The operating system's text of a refused connection, as printed.
const REFUSED: &str = "Connection refused (os error 61)";

/// `shown` with the operating system's text of a refused connection the
/// one printed.
fn masked(shown: &str) -> String {
    let Some((before, after)) = shown.split_once(CANNOT) else { return shown.to_owned() };
    let before = before.rsplit_once("): at ").map_or_else(|| before.to_owned(), |(head, _)| format!("{head}): "));
    let rest = after.split_once(" [").map_or(String::new(), |(_, cite)| format!(" [{cite}"));
    format!("{before}{CANNOT}{REFUSED}{rest}")
}

/// `shown` with each error's place a mark, as the port that stands for
/// the printed one may be longer than it, and move the places after it.
fn placed(shown: &str) -> String {
    shown
        .lines()
        .map(|line| line.rsplit_once(PLACE).map_or_else(|| line.to_owned(), |(before, _)| format!("{before}{PLACE}#)")))
        .flat_map(|line| [line, "\n".to_owned()])
        .collect()
}

/// ANN's client of one server, and the other server, BOB's.
fn servers() -> (Client, Running, String) {
    let db = Database::new();
    db.schema("CREATE SCHEMA AUTHORIZATION ANN").unwrap();
    let other = Database::new();
    other.schema("CREATE SCHEMA AUTHORIZATION BOB").unwrap();
    let server = start(&other, &[]);
    let at = format!("localhost:{}", server.address.port());
    (Client::of(&db, "ANN"), server, at)
}

/// Runs the examples of `page` as `ann`, the second server at `at`.
fn runs_at(ann: &mut Client, page: &str, at: &str) {
    let all = examples(page);
    assert!(!all.is_empty(), "{page} shows examples");
    for (n, example) in all.iter().enumerate() {
        let Example::Sql { sql, shown: Some(printed) } = example else { panic!("{page}, example {n}, shows no output") };
        let shown = placed(&masked(&ann.shown(&sql.replace(PRINTED_AT, at))));
        assert_eq!(shown, placed(&printed.replace(PRINTED_AT, at)), "{page}, example {n}:\n{sql}");
    }
}

/// Verifies: [ISO/IEC 9075:1992 §15.1, §15.2, §15.3] RULES.md R-DOC-8. The
/// examples of CONNECT run as printed, then those of SET CONNECTION of
/// the connection OWNERDB current, and those of DISCONNECT of the
/// default connection current.
#[test]
fn the_connection_examples_run_as_printed() {
    let (mut ann, other, at) = servers();
    runs_at(&mut ann, "sql/statements/connect.md", &at);
    drop(ann);
    let (mut ann, _, _) = servers();
    ann.shown(&format!("CONNECT TO '{at}' AS 'OWNERDB' USER 'BOB';"));
    runs_at(&mut ann, "sql/statements/set-connection.md", &at);
    drop(ann);
    let (mut ann, _, _) = servers();
    ann.shown(&format!("CONNECT TO '{at}' AS 'OWNERDB' USER 'BOB';"));
    ann.shown("SET CONNECTION DEFAULT;");
    runs_at(&mut ann, "sql/statements/disconnect.md", &at);
    drop(ann);
    drop(other);
}
