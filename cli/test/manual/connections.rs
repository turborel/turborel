//! The examples of CONNECT, SET CONNECTION and DISCONNECT, run as printed.
//! The client is ANN's at one server, and BOB is a user of another, which
//! the pages name at port 7492. The port the test's server has stands for
//! it, and the operating system's text of a refused connection for the one
//! printed, which differs from one system to another.

use turborel::db::Database;

use super::{Client, Example, examples};
use crate::common::{Running, start};

/// The second server's address as the pages write it.
const PRINTED_AT: &str = "localhost:7492";
/// What a refused connection's failure begins with.
const CANNOT: &str = "cannot connect: ";
/// The operating system's text of a refused connection, as printed.
const REFUSED: &str = "Connection refused (os error 61)";

/// `shown` with the operating system's text of a refused connection the
/// one printed.
fn masked(shown: &str) -> String {
    let Some(at) = shown.find(CANNOT) else { return shown.to_owned() };
    let from = at.saturating_add(CANNOT.len());
    let to = shown[from..].find(" [").map_or(shown.len(), |i| from.saturating_add(i));
    format!("{}{REFUSED}{}", &shown[..from], &shown[to..])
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
        let shown = masked(&ann.shown(&sql.replace(PRINTED_AT, at)));
        assert_eq!(shown, printed.replace(PRINTED_AT, at), "{page}, example {n}:\n{sql}");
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
