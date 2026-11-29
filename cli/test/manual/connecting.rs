//! The examples of CONNECT, SET CONNECTION and DISCONNECT, run as
//! printed, in that order, by ANN's client of one server, beside another
//! of which BOB is a user.

use turborel::db::Database;

use super::{Client, Example, examples};
use crate::common::start;

/// The address the pages give the other server.
const OTHER: &str = "localhost:7492";

/// Verifies: [ISO/IEC 9075:1992 §15.1, §15.2, §15.3] [DESIGN] RULES.md
/// R-DOC-8, D46. The examples of CONNECT, SET CONNECTION and DISCONNECT
/// run as printed, in that order, in one session of ANN's. The other
/// server is reached at its own address where the pages write
/// `localhost:7492`, and shown as they write it.
#[test]
fn the_connection_examples_run_as_printed() {
    let other = Database::new();
    other.create_user("BOB", b"x").unwrap();
    let served = start(&other, &[]);
    let address = format!("127.0.0.1:{}", served.address.port());
    let db = Database::new();
    let mut ann = Client::of(&db, "ANN");
    for page in ["sql/statements/connect.md", "sql/statements/set-connection.md", "sql/statements/disconnect.md"] {
        let all = examples(page);
        for (n, example) in all.iter().enumerate() {
            let Example::Sql { sql, shown: printed } = example else { continue };
            let shown = ann.shown(&sql.replace(OTHER, &address)).replace(&address, OTHER);
            if std::env::var_os("MANUAL_SHOW").is_some() {
                eprintln!("@@@ {page}, example {n}\n{shown}@@@");
                continue;
            }
            assert_eq!(Some(shown.as_str()), printed.as_deref(), "{page}, example {n}:\n{sql}");
        }
        assert!(!all.is_empty(), "{page} shows its examples' output");
    }
}
